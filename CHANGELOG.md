# 变更记录

本项目的所有重要变更记录于此文件。

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

## [0.1.9] - 2026-12-17

### 修复：文件末尾连续按 Enter 不新增行

**现象**：光标在文件末尾连续按回车时，从第二次起没有新行出现；如果文件原本就以
换行结尾，则第一次按回车也没有任何反应。

**根因**：文件以 EOL 结尾时，末尾之后是只存在于编辑面的**虚拟空行**。
`line_of_offset(len)` 会把这个位置报成最后一行，而核心层按读文件口径计算的
`offset_of_line(total_lines)` 返回 `None`（最后一条行尾之后没有真实字节，不算
一行）。`Editor::newline` 用的是不带虚拟行信息的 `DocSource`：
`line_start(line)` 查不到行首就 `continue`，唯一的光标被跳过，`edits` 为空并返回
`Unchanged`。所以没有文件尾换行的文件第一次回车能成功，但插入的换行让文档从此
以 EOL 结尾，下一次回车便开始失效。

**修法**：

- `Editor::newline` 在有效光标位于文件尾且文档以 EOL 结尾时，先取虚拟尾行的行号，
  再用 `DocSource::with_tail` 查询行首与行文本；该行按空行处理（不复制上一行的
  缩进），回车插入本文档的 EOL，并把光标移到新的文件尾。
- `DocSource::line_of` 对已知的虚拟尾行直接返回保存的行号，不重复扫描尾部。
- 新增回归测试
  `editor::tests::repeated_enter_at_eof_after_a_trailing_newline_keeps_adding_lines`
  （LF 连续三次、逐次撤销、CRLF 连续两次）与
  `app::tests::repeated_enter_at_the_end_of_a_trailing_newline_shows_each_new_line`
  （文档长度、光标位置、视口新增空行与光标可见性）。
- 用真实窗口对安装版 0.1.8 与修复版做对照：输入 `head` 后连续投递四次 Enter，
  再输入 `X` 并保存退出。0.1.8 落盘为 `head\nX`（只有第一次 Enter 生效）；
  修复版落盘为 `head\n\n\n\nX`（四次 Enter 各新增一个 LF），且正常退出。
  全量 `cargo test --workspace --locked` 通过。

## [0.1.8] - 2026-12-17

### 修复：输入普通字符/空格/标点时窗口卡死（Application Hang）

**现象**：在普通窗口里打开文件后，输入小写字母、空格或 `Shift+;` 得到的 `:`，
窗口会突然不再响应，随后被 Windows 以 `Application Hang` 关闭；事件日志为
`AppHangB1`（`editor.exe 0.1.7.0`），有时只留下事件记录，没有 `hang-*.log`。
重开文件但不输入，或进入专注/纯预览模式时，又可能看不出来。

**根因（有主线程转储）**：`WM_CHAR` 的字符去向判断在外层 `with_cell` 已持有
全局 `CELL`（不可重入的 `std::sync::Mutex`）时，又调用 `findall_open()`；后者
再次锁同一个 `CELL`，主线程永久等待自己。2026-12-15 的转储在
`ntdll!NtWaitForAlertByThreadId → KERNELBASE!WaitOnAddress → Mutex::lock_contended`
停住，锁地址即 `CELL`；2026-12-17 的两次事件日志里，`ime.log` 分别终止于
`WM_CHAR 's'` 与 `WM_CHAR ':'`。缺陷由 0.1.7 系列里加入 Find All 的提交
`8eb0ab8` 引入。

**修法**：

- 新增 `window_char_route()`，在**同一次** `CELL` 临界区里直接从 `AppState` 读取
  结果列表/命令面板/Find All/项目搜索等全部判据，不再调用任何会再次锁 `CELL`
  的辅助函数；`wnd_proc` 的 `WM_CHAR` 分支改用它。
- 测试构建的 `with_cell` 增加线程局部重入哨兵：同类自锁以后会让回归测试
  立即失败，而不是挂死整个测试进程（不改变生产行为）。
- 新增回归用例 `window_char_route_reads_findall_without_reentering_cell`；
  把旧的嵌套调用放回时用例明确失败，修复后通过。全量 `cargo test --workspace`
  通过。

## [0.1.7] - 2026-12-10

### 修复：转换「保存为…格式」时窗口「未响应」（Application Hang）

`save_converted` 在**主线程**上同步转换编码（`save_convert::export_converted`），
期间只 `repaint_now` 重画、**不派发消息**。Windows 的判据是「窗口在约 5 秒内没有处理过
消息」—— 一旦成立就把标题栏刷成「未响应」，用户一关，系统按 `Application Hang`
直接结束进程（本机事件日志里就有两次 `editor.exe 0.1.3.0 停止与 Windows 交互并已关闭`）。
大文件 + 慢盘时这条路径是几秒到几十秒。

现在转换的进度回调里会**喂消息**（`pump_messages_while_busy`）：只解队列、只派发，
**不碰邮箱、不进 `run_op`** —— 转换期间仍然不能重入编辑，但窗口持续响应、持续重绘，
系统不会再判定它「未响应」。`WM_QUIT` 被显式塞回队列（否则消息循环会永远退不出来），
这条由 `the_busy_pump_puts_wm_quit_back` 用真实线程消息队列钉住。

### 修复：每次 `Alt+Tab` 回窗口都全量重读文件树

E18 的「回到窗口时重读根目录」是**同步、全量**的（`tree.reload` 走遍所有根的所有已
展开目录，在主线程上）。普通项目几十毫秒，但在网络盘 / 休眠盘 / 超大目录上，一次
`Alt+Tab` 就能把主线程按住几秒 —— 又是一次「未响应」。而「磁盘上变了什么」本来就有
`ReadDirectoryChangesW` 那条更细的路在盯着（只重读变化的根），激活时的全量重读只是
兜底。现在它被限流到**最少 3 秒一次**（`TREE_REFRESH_MIN_GAP_MS` / `tree_refresh_due`）。

### 已知残留（这一版没动）

- `poll_reload` 的每秒 `stat` 与「干净文档自动重载」仍在主线程上：路径挂在已失效的
  网络共享上时，第一次 `metadata()` 仍可能长时间阻塞。彻底解决要把它挪到
  `tree_watch` 那样的独立线程（事件驱动 + 后台读），属于下一版的结构性改动。
- WebView2 预览的首次创建、TSF 的同步 COM 调用同样是主线程阻塞点，量级通常 1–2 秒，
  但浏览器进程被挂住时会拖长。

## [0.1.6] - 2026-12-10

### 修复：从终端启动后，关掉终端（或按 Ctrl+C）会把编辑器静默杀掉

**现象**：安装版从终端 `pdc .` 启动，用了一段时间后窗口**自己消失** —— 没有未保存
确认面板、没有崩溃报告、也不写退出备份。

**根因（实测复现）**：`console.rs` 为了让 GUI 进程能往终端写字，会
`AttachConsole(ATTACH_PARENT_PROCESS)` 到父进程的控制台；从那一刻起本进程就是
**那个控制台的成员**，而全仓库没有 `SetConsoleCtrlHandler`，于是系统按默认处理
直接 `ExitProcess`。实测（0.1.3 安装版，`pdc.cmd` 的 `start /b` 形态）：

| 启动形态 | 关掉那个终端 |
|---|---|
| `start /b "" editor.exe` | 进程消失，`window.txt` / `ime.log` 均未改写 |
| `start /b "" editor.exe > out.txt` | 进程存活（没有挂到控制台上） |
| 从无控制台父进程启动（= 双击快捷方式） | 无关（`console=no`） |

**修法**：

- `console::install_console_guard()`：开窗路径装 `SetConsoleCtrlHandler`。
  `Ctrl+C` / `Ctrl+Break` **吞掉**（终端里的 Ctrl+C 不是「关掉编辑器」的意思）；
  关终端 / 注销 / 关机则投 `WM_PDC_EMERGENCY_QUIT`，主线程按「写退出备份 + 正常退出」
  收场 —— 系统只给约 5 秒，这是这种情况下唯一有意义的两件事。
- `StdioKind::Null`：`NUL` 是字符设备，`GetFileType` 与真控制台同为 `FILE_TYPE_CHAR`，
  旧判据因此把 `editor.exe >nul` 当成「有控制台」并照样 `AttachConsole`（`>nul` 挡不住
  上面的问题）。现在用 `GetConsoleMode` 把两者分开，`>nul` 归入「不要控制台」。
- `WM_QUERYENDSESSION` / `WM_ENDSESSION` 之前**完全没处理**（注销 / 关机同样静默丢内容），
  现在与关终端走同一条「先备份再退出」。
- `installer/pdc.cmd`：常态路径（不带 `--wait`、不带任何 `--参数`）把两条流接到 `NUL`，
  编辑器因此不挂到终端上 —— **关终端与它彻底无关**；需要等窗口或读输出时保持原样。
- `console::detach_console()`：开窗之后**主动脱离**启动它的那个控制台，于是
  「任何人以任何方式从终端启动」都不再被终端带走（与 `code .` 同一个结果）。
  依据：`CTRL_CLOSE_EVENT` 扛不住 —— 处理器返回后系统照样 `TerminateProcess`，
  信号层面只能把 `Ctrl+C` 变无害、并争取几秒写备份。`PDC_KEEP_CONSOLE=1` 可关掉脱离。

### 修复：诊断输出不再能杀进程（`stderr` 管道断掉时的 panic）

**现象**：一份真实的崩溃报告 —— `类型: panic`，`failed printing to stderr: 管道正在被关闭。
(os error 232)`，进程已运行 771 s，最后一条动作是 `scroll`。Rust 的 `println!` / `eprintln!`
写失败时是 `panic!`，配合 `panic = "abort"` 等于「打一行日志就杀进程」。

**修法**：

- 新增 `crate::diag`：`diagln!` / `diagf!` 写失败时把 `stderr` 重挂到 `NUL` 并**继续跑**，
  之后所有写都成功。`app.rs` 的 43 处诊断与 `main.rs` 的 GUI 路径输出全部改走它。
- `crates/core/src/index.rs` 的 `PDC_DEBUG_L2`（在滚动热路径上）改成忽略错误的 `write!`。
- 命令行**载荷**（`--json` 的 JSON、`--diff` 的 diff）仍走 `println!`：写不进去应该体现
  在退出码上，不该被悄悄吞掉。

### 修复：安装器沙箱不再污染真实的卸载登记

`install.ps1` 曾经绕过 `Set-PdcSandbox` 直接写
`HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectDocs` ——
一次 `installer\test-install.ps1` 就把**真实**的卸载项改成了临时目录
`…\.pdc-tmp\…\installed`，于是「设置 → 应用 → 卸载 ProjectDocs」指向一个不存在的脚本。
现在卸载项全部走 `Set-PdcRegistryValue`（沙箱里只写 `registry.json`），并支持 DWORD 值。

### 修复：安装器把同一个注册表键上的值互相清空

`Set-PdcRegistryValue` 里那句无条件的 `New-Item -Force -Path $target`：对**已存在**
的注册表键，`New-Item -Force` 会先把值**全部清空**再重建。实测：

```text
设置 A=first 之后属性: [A]
再 New-Item -Force 同一路径后属性: []      ← A 被清掉
```

于是同一个键上写第二个值时第一个就没了 —— 卸载项最后只剩 `EstimatedSize`
（`DisplayName` / `InstallLocation` / `UninstallString` 全空），
右键菜单 `Directory\shell\ProjectDocs` 只剩 `command`（标题与图标丢失）。
现在改成「缺了才建」（`Test-Path` 之后再 `New-Item`）。

### 修复：安装器可能「看起来卡住」几分钟

`Publish-PdcEnvironmentChange` 里的 `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE,
…, 5000)` 是**逐个**顶层窗口发送的：桌面上窗口一多、或有一个不响应的窗口，这次调用
就会把「两秒装完」拖成好几分钟（实测卡在 `Add-PdcInstallPath` 之后）。环境变量提示
只是让**新开的终端**拿到 `pdc`，不该拖住安装 —— 现在改由隐藏子进程异步广播，
安装器立刻返回。

## [0.1.5] - 2026-12-09

### 发行与文档

- 安装版新增 `pdc` 命令：新开终端执行 `pdc .` 或 `pdc <目录>` 打开工作区，支持带空格路径与 `--wait`；覆盖升级更新命令，卸载清理命令。
- 新增帮助菜单与 `F1` 用户手册入口，并提供键盘快捷键和关于信息。
- 修复文件树点击选区与脚本高亮中断、长文档滚动条拖动中断、短文档 minimap 滚动映射。
- 修正并发截断测试的同步与退出条件：写线程持续到读者实际观察到代际变化，并设置等待上界，避免 CI 因未命中故障注入而误失败。
- 根 README 精简为产品定位、核心优点、限制与快速上手；完整能力表、实测和技术说明移至 `docs/FEATURES.md`，发布包同步收录。

## [0.1.3] - 2026-12-09

### F6-1 / F6-2 多选（`Ctrl+单击`）+ 批量删除（一份决策记录定范围）

**范围决定**：计划把 F6 标为「P3，暂不做」，并且它其实是四件事（多选 / 批量 / 图标 /
拖放）。四件风险差一个数量级 —— 多选只碰选择模型，拖放移动是**一次手势改多个文件在
磁盘上的位置**（同名覆盖、跨卷、中途取消、打开着的标签、监听事件配对，任何一条答错都是
数据破坏）。决策记录写在 `research/FILE-BROWSER-F6-DECISION.md`：**交付多选 + 批量删除，
推迟拖放 / 批量重命名 / 类型图标**，并写明各自的前置条件。

**修法**：

- `WindowRun::tree_multi: BTreeSet<PathBuf>` —— 与 `tree_selected_path` 同一条纪律：
  **路径是身份**；`refresh_tree` 把它换算成这一帧的行号交给 `TreePanel::selected_extra`；
- `Ctrl+单击` **只改集合**：不打开文件、不展开目录（多选是"挑一批东西"，打开是"看这一个"）；
  普通单击清空集合（与资源管理器一致）；
- 渲染：多选的行铺选中底色，但**聚焦竖条只有一条**（它表示"键盘游标在这儿"）；
- 批量删除：确认框写「删除 N 项」（单个目标仍写名字 / 类型 / 只读），执行走 F5-4 的
  `DeleteReport`，状态栏「成功 N / 失败 M + 原因」；成功后清空多选并对每个目标
  `mark_deleted`（F5-3 的「已删除」标记对批量同样生效）。

**断言**：

- `ctrl_click_toggles_the_multi_selection_without_opening_anything` —— 两次 Ctrl+单击
  得到 2 项、再点一次退 1 项、**标签数不变**（多选不打开文件）；普通单击清空集合并且
  **真的会打开文件**（两条路必须分清）；
- `batch_delete_asks_once_for_the_whole_selection` —— 集合 2 项 + 游标 1 项 → 问句写
  「3 项」、待确认列表 3 条、替身被调 3 次、删完清空多选。

文档同步：用户手册 §4.3、README 快捷键表、ROADMAP、SPEC FR-6.1、
research/FILE-BROWSER-F6-DECISION.md。

### F5-4 删除结果清单：成功 N / 失败 M + 每条原因

**症状**：删除失败只回一个错误；批量删除（F6 的多选）会**部分成功**，而那时回一个
`Err` 等于说"什么都没成"、回 `Ok` 又等于说"全成了"—— 两种都不诚实。

**修法**：

- `tree_ops::DeleteReport { done, failed: Vec<(path, OpError)> }` + `delete_many`：
  逐条记账，**某个失败不中断其余的**；
- `summary(permanent)` 一句话：全成 → `已删除 N 项（可从回收站还原）` /
  `已永久删除 N 项（不可从回收站还原）`；有失败 → `删除完成：成功 N 项，失败 M 项；
  原因：a.txt（被别的程序占用）、… 等 M 项`（原因只列前三条，状态栏只有一行）；
- `perform_tree_delete` 改用 `delete_many`，成功与失败两条路径都用同一句 summary；
  失败时输入条的 `⚠` 仍然给**第一个**失败的那句具体原因（可就地重试）。

**断言**：

- `delete_many_reports_success_and_failure_per_path` —— 三个路径一个失败：**三条都被
  尝试**、`done=2 / failed=1`、summary 里有"成功 2 项 / 失败 1 项 / busy.txt /
  被别的程序占用"；全成功与全失败各一句；**超过三条原因收尾成「等 5 项」**；
- `confirming_the_delete_removes_the_row_through_the_ops_layer` 补一条：
  状态栏**恰好**是 `已删除 1 项（可从回收站还原）`。

文档同步：用户手册 §4.3（删除反馈）。

### F5-3 删掉一个已打开的文件：缓冲保留、标签标「已删除」、下次保存走另存为

**症状**：在树里删掉一个正打开着的文件之后，标签仍显示原名、内容也还在内存里 ——
下一次 `Ctrl+S` 会**悄悄把同名文件重新写出来**，用户以为自己删掉了。

**修法**：

- `Buffer::deleted_on_disk` + `is_deleted_on_disk()` / `needs_target_before_save()`；
  缓冲**不销毁**（静默丢掉没保存的改动是数据丢失，不是删除）；
- `Documents::mark_deleted(path)`：标记路径本身**与它下面的所有缓冲**（删目录时目录里的
  文件也算），返回被标记的数量；
- 标签标题后缀「（已删除）」（与既有的「（打不开）」同一处逻辑）；
- `start_save` 把"无标题"与"文件已被删掉"合并成同一条前置：**先问另存为**
  （`needs_target_before_save()`）—— 直接写会新建一个同名文件，那多半不是用户想要的；
- `Buffer::set_path`（另存为之后）清掉标记。

**断言**：`deleting_an_open_document_keeps_the_tab_and_marks_it_deleted` ——
删除后**标签数不变**、缓冲 `is_deleted_on_disk()` 为真、`needs_target_before_save()`
为真（下一次保存必须先问目标）、**活动标签标题含「已删除」**。

文档同步：用户手册 §4.3。

### F5-2 删除前先问：`Delete` 进回收站、`Shift+Delete` 永久删除

**症状**：有了删除能力（F5-1）却没有入口，也没有确认 —— 误按一下就没东西了。

**修法**：

- 命令 `TreeDelete`（表 105 → 106，菜单写盘组第四项）；树焦点下 `Delete` = 进回收站，
  `Shift+Delete` = 永久删除；右键菜单里那一项固定是"进回收站"（永久删除只在键盘上）；
- `tree_delete_entry`：先查一次 `metadata` 判断只读（**不递归**、**不统计目录项数** ——
  计划明确要求；一个 `node_modules` 的递归统计会卡住 UI 线程几秒）；
- 确认问句一行写全：`删除「name」？（文件/目录，只读）；可从回收站还原 · Enter 确认 ·
  Esc 取消`（永久删除那条改成「不可从回收站还原」）；
- `perform_tree_delete(hwnd, run, path, permanent, ops)` 把 `DeleteOps` 当参数传 ——
  生产传 `RealDelete`，测试传替身（测试不该往用户回收站扔文件）；
- 成功后：关确认框、刷新树、清掉右键目标、状态栏写"已删除（可从回收站还原）"。

**为什么确认框用输入条而不是关窗那套三按钮面板**（计划里建议复用）：那套面板的按钮是
**保存 / 放弃 / 取消**（`close::BUTTONS` + 定长 3 的 `Layout.buttons`），删除只需要两个
答案；为两个按钮去泛化一条已有像素断言的路径，收益不抵风险。代价是问句只有一行 ——
所以把"是什么、是不是只读、能不能还原、按什么确认"全写进了那一行。

**断言**：

- `deleting_a_tree_row_asks_for_confirmation_first` —— 确认框里有名字 / 类型 /
  可还原性；**此时磁盘上什么都没发生**；永久删除的问句措辞不同；
- `confirming_the_delete_removes_the_row_through_the_ops_layer` —— 确认后替身恰好被调
  一次（`permanent=false`）、确认框关闭、右键目标与待确认状态清空。

文档同步：用户手册 §4.3、SPEC FR-6.1、ROADMAP。

### F5-1 删除到回收站（`SHFileOperationW`）+ 可替换的删除能力

**症状**：树里没有任何删除入口。

**修法**：

- `tree_ops::DeleteOps` + `RealDelete`：`SHFileOperationW` + `FOF_ALLOWUNDO`
  （进回收站）；不给该标志 = 永久删除（`Shift+Delete` 那条路）。`FOF_NOCONFIRMATION`
  / `FOF_SILENT` / `FOF_NOERRORUI` 三个标志保证它不会自己弹窗 —— 确认由我们自己的面板做；
- `OpError::Cancelled`：系统策略强制确认、用户在那一次删除里点了取消 —— 既不是成功
  也不是系统错误，单独一句话（「删除被取消（没有改动任何文件）」）；
- `delete_path(path, permanent, ops)` 是唯一入口，`app` 只调它。

**为什么用老 API 而不是计划里的 `IFileOperation`**：本项只需要"删一个路径、能进回收站"。
`SHFileOperationW` 一个结构体一次调用，不需要 `CoInitialize`、不需要实现进度 sink，
也不会在错误路径上留下未释放的 COM 对象。它被标记为 deprecated —— 这一点写进了
`tree_ops` 的注释与 `Cargo.toml` 的 feature 注释，而不是隐瞒。

**断言**：

- `delete_path_asks_the_ops_layer_with_the_right_mode` —— 替身记下两次调用
  （`permanent=false` / `true`）与失败透传；
- `a_real_permanent_delete_removes_the_file` —— **真实** `SHFileOperationW` 删一个临时文件
  （不进回收站那条**刻意不测**：跑一次测试就往用户回收站扔文件不可接受；两种模式共用
  同一次系统调用，只差一个标志，而"模式传对了"已由替身断言钉住）。

文档同步：用户手册 §4.3、SPEC FR-6.1。

### F4-6 写盘失败：状态栏一行 + 输入条红字，原因逐条可读

**症状**：新建 / 改名失败时若只回一个 `io::Error`，用户看到的是"系统错误 32"这种
没法行动的东西。

**修法**（映射表在 F4-3 已写进 `OpError::from_io`，**这一项接的是"两个地方都要说话"**）：

- 失败原因**同时**写进状态栏（`创建失败：…` / `重命名失败：…`）与输入条的 `⚠`
  （用户可能正盯着任一处；输入条**不关**，可以就地改名重试）；
- 六种原因各有中文句子：占用（共享冲突 32/33）、路径太长（206/3）、拒绝访问（5）、
  已存在（80/183）、不存在（2）、其它（带原始错误码）。

**断言**：

- `tree_ops::io_errors_map_to_readable_reasons` —— 六个 Windows 错误码 → 六句原因（F4-3）；
- `a_failed_rename_explains_itself_in_the_status_bar_and_the_prompt` —— 造一个**真实失败**
  （输入条开着的时候源文件被别处删掉）→ 输入条说「源文件不存在」、状态栏说
  「重命名失败：源文件不存在…」、输入条仍然开着。

> 计划里那条「真窗口 / IME 下输入中文名」的验收**不再需要**：F4-2 用的是顶部输入条，
> 它的 IME 组合串通道是既有功能（已有测试覆盖），没有引入行内编辑那套新风险。

文档同步：用户手册 §4.3（失败原因）。

### F4-4 大小写改名的端到端确认（两步、临时名不残留）

**症状**：`a.txt` → `A.txt` 这种改名在 Windows 上最容易出错 —— 直接在大小写不敏感
的文件系统上改，某些路径（共享文件夹、重定向卷）会失败。

**修法**：规则本身（`tree_ops::rename_plan` → 先改临时名、再改目标名，第二步失败回滚）
在 F4-3 就已实现并单测；**这一项补的是端到端确认**：走完整的 `confirm_tree_rename`，
证明应用层真的用了那份计划。

**断言**：`case_only_rename_uses_two_steps_and_ends_with_the_new_name` ——
因为 Windows 大小写不敏感，`Path::exists` 对两种拼写都返回 true，所以断言的是
**列目录里的真实名字**：目录里只剩 `A.txt` 一个条目、**没有 `tmp-rename` 残留**、
输入条关闭、树里选中的是新名字。

文档同步：用户手册 §4.3（已在 F4-3 条目里写明"内部走两步"）。

### F4-2 重命名（顶部输入条）+ 一个被断言抓到的真缺陷

**症状**：树里不能改名。

**修法**：

- 命令 `TreeRename`（表 104 → 105）+ 右键菜单写盘组第三项；只对**非根**目标可用
  （工作区根是会话与监听的一部分，改名会让"根指向哪里"静默变化 —— 正确做法是先移除
  根，再用新路径加回来，这句写在禁用原因里）；
- `tree_rename_entry`：预填当前名字开输入条；`confirm_tree_rename`：
  校验 → 名字没变=取消 → 目标已存在且**不是**大小写改名 → 说清冲突 →
  **目标被另一个打开文档占着 → 改盘之前就拒绝**（F4-5 的 `adopt_renamed_path` 也拒绝，
  但那时磁盘已经动了，所以这里要提前）→ `tree_ops::rename_plan` 执行 → 缓冲改认新路径
  → 刷新树 + 选中新项。

**被断言抓到的真缺陷**（这就是"走真实保存路径再断言"的价值）：

> 第一版只调了 `Buffer::set_path`，测试立刻红在「保存目标」那一条：
> `Document::path` 仍是旧路径 —— 也就是说**标签显示新名字、Ctrl+S 却会写回旧名字**。
> 修法是给 `Document` 加 `adopt_renamed_file(path)`：重开映射 + 换路径，但
> **不**重置片段树、**不**动撤销栈（改名没有改变任何字节，未保存的编辑必须还在）。
> 反过来若借用 `adopt_saved_file`，片段树会被重置成磁盘内容 —— 用户没保存的编辑
> 会静默消失，那是数据丢失。

**断言**：

- `renaming_an_open_document_updates_the_tab_path_and_save_target` —— 磁盘改名、
  旧名不留空壳、标签路径、**`Document::path`（保存目标）**、树里选中新项；
- `rename_into_an_existing_name_says_which_file_conflicts` —— 原因里带冲突文件名、
  源文件还在、目标文件字节未被覆盖。

文档同步：用户手册 §4.3、SPEC FR-6.1。

### F4-5 改名与打开缓冲的联动（模型层）

**症状**：磁盘上的文件改了名之后，指向它的那个标签仍然记着旧路径 —— 再保存会写到
一个已经不存在的名字上（或悄悄新建一个旧名字的文件）。

**修法**：`Documents::adopt_renamed_path(from, to)`，三种结果各有断言：

| 情形 | 结果 |
|---|---|
| 没有缓冲指向 `from` | `Ok(false)`（树里改名一个没打开的文件） |
| 有一个缓冲指向 `from` | `Ok(true)`：路径、短名、**监听基线**一起换（`watch.rebless`），外部改动状态清空 |
| `to` 已被**另一个**缓冲占着 | `Err(那个下标)` —— 拒绝 |

拒绝的理由写进注释：两个 `Document` 映射同一文件会互相覆盖，撤销历史也会分叉
（与 `open_into_window` 的「同一路径打开两次 → 切过去」是同一纪律的两面）。

**断言**：`documents::adopting_a_renamed_path_moves_the_buffer_and_refuses_occupied_targets`
（三种情形 + 「拒绝时连活动下标都不动」）。

> 应用层接线（右键「重命名」→ 输入条 → 落盘 → 调这个函数）在 F4-2 里。

### F4-1 新建文件 / 新建文件夹（输入条 + 不覆盖 + 建完选中）

**症状**：树里没有"新建"入口 —— 想加一个笔记要离开应用去资源管理器。

**修法**（与 F4-2 一起把"内联编辑"改成**顶部输入条**，理由见 F4-2 条目）：

- 命令 `TreeNewFile` / `TreeNewFolder`（`Command` 表 102 → 104），右键菜单最上面多一组
  （八项 → 十项）；
- `tree_new_entry`：算目标目录 —— 右键目录（含根）→ 它里面；右键文件 → 它的父目录；
  没目标 → 第一个工作区根。目录**在打开输入条那一刻**定下来存进 `tree_new_parent`
  （用户打字期间外部刷新不该改变"建在哪"）；
- 默认名 `新建文件.txt` / `新建文件夹`，同名时 `新建文件 (2).txt`（`tree_ops::default_names`）；
- `confirm_tree_new` 的四步顺序：**先校验**（非法名字一次盘都不写）→ 再查同级重名
  （说清是哪一项冲突）→ 才 `create_new` 写盘 → 成功刷新树 + 选中新项 + 状态栏一行；
- 失败原因留在输入条上（`⚠`），所以用户可以原地改名重试。

**断言**：

- `new_file_opens_the_prompt_with_a_default_name`（默认名 + ` (2)` 递增 + 两种 kind）；
- `new_file_rejects_illegal_names_before_touching_disk`（**目录条目数不变**、原因可见、
  输入条不关；重名时文案带文件名）；
- `new_file_creates_it_on_disk_and_selects_it_in_the_tree`（文件真的存在、输入条关闭、
  选中项就是它、`tree_new_parent` 清空）。

文档同步：用户手册 §4.3、SPEC FR-6.1。

### F4-3 文件名的校验与「写盘出口」（新模块 `tree_ops`）

**症状**：这一片开始本应用要**写文件系统**（新建 / 改名），而名字校验、默认名、
大小写改名、失败原因这些规则原来一条都不存在。

**修法**（新模块 `crates/shell/src/tree_ops.rs`，纯逻辑 + 唯一写盘出口）：

- `validate_name`：空名字 / `.` `..` / `\ / : * ? " < > |` 与控制字符 / 尾随点或空格 /
  保留设备名（`CON` `NUL` `COM1`…，**带扩展名也算**）/ **135 字符**上限（探索器的口径，
  不是 NTFS 的 255 —— 两边不一致比两边都窄更让人困惑），每条都有给人看的一句话；
- `default_names`：`新建文件.txt` → `新建文件 (2).txt`（有扩展名时插在扩展名前）；
- `rename_plan`：**大小写改名走两步**（`a.txt` → `a.txt.tmp-rename-<pid>` → `A.txt`），
  并把「第二步失败 → 回滚第一步」写进 `execute`；
- `FileOps` trait + `RealOps`（`create_new` 不覆盖、rename 前先判目标存在）+
  `CountingOps`（只记账，测试能断言「非法名字一次盘都没写」）；
- `OpError`：占用（32/33）/ 路径太长（206/3）/ 拒绝访问（5）/ 已存在（80/183）/ 不存在（2）
  逐条给中文原因 —— **先看 `raw_os_error` 再看 `ErrorKind`**，因为 206 与 32 在 Rust 侧
  会被折叠成 `InvalidInput` / `Uncategorized`。

**断言**（6 条，全部在旧代码上红 —— 模块都不存在）：

- `illegal_names_are_rejected_with_a_reason_each`（十一类非法输入 + 五个正常名字）；
- `default_names_bump_the_counter_until_free`（带扩展名 / 不带扩展名两种）；
- `case_only_rename_needs_a_temporary_name`（两步 vs 一步；跨目录同名仍一步）；
- `write_calls_match_the_plan_shape`（1 次 vs 2 次）；
- `executing_a_two_step_rename_writes_twice_and_rolls_back_on_failure`（第二次失败回滚）；
- `io_errors_map_to_readable_reasons`（六个 Windows 错误码 → 六句原因）。

> 修这个模块时踩到一个真坑：`Error::from_raw_os_error(206)` 的 `kind()` 是
> `InvalidInput`，我先按 `ErrorKind` 分派就把"路径太长"归成了"其它" —— 测试立刻抓到，
> 改成**原始码优先**。

文档同步：用户手册 §4.3（命名规则）。

### F3-2 / F3-3 / F3-4 只读动作族 + 命令表同源 + 树目标上下文

（这三项的提交在 `8df6726` / `28730d7` / `629ffa5`；本条目补上 CHANGELOG 侧的记录，
下面的 F3-1 条目只写了弹出层。）

**F3-2 动作实现**：`ScrollOp::TreeContext(TreeContextAction)` 一条前置（取目标 + 没有就
在状态栏说话），八个动作：打开（目录 = 展开/折叠）、纯预览打开、复制路径、**复制相对路径
（相对于所属根）**、在资源管理器中显示（`explorer /select,`）、作为工作区根添加、折叠子树
（新增 `Tree::node_of_path`）、刷新。计划里两项**刻意不做**并写明理由：在新标签打开
（本项目不允许同一文件开两个标签）、在此文件夹中搜索（搜索范围粒度是工作区根）。

**F3-3 命令表同源**：八项进 `Command` 枚举 + `CommandMeta`（命令表 94 → 102），
`enabled()` 全部由 F3-4 的树字段判定，`ops()` 投同一个 `ScrollOp`。八项进"刻意无加速键"
豁免表 —— 它们作用于**右键目标**，给全局键就要回答"没有目标时按了会怎样"。

**F3-4 上下文**：`CommandContext` 增加 `tree_has_target` / `tree_target_is_dir` /
`tree_target_is_root` / `tree_target_is_open_doc` / `tree_target_expanded` 五个 bool
（保持 `Copy`：菜单、工具栏、冻结快照都按值传；**路径不进上下文** —— 它住在
`WindowRun::tree_target`，上下文只答"能不能点"）。

**断言**：`menu::the_tree_context_menu_differs_for_file_directory_root_and_gap`（四种目标
的可用态矩阵）、`app::right_click_on_the_tree_never_moves_the_document_caret`、
`app::right_click_on_the_tree_gap_opens_a_menu_without_a_target`、
`commands::tree_commands_follow_the_right_click_target`、
`app::the_command_context_reports_the_tree_target`。

### F3-1 文件树右键菜单（第四个弹出层）

**症状**：树里右键没有任何反应 —— 想要"复制这个文件的路径"只能先打开它再用别处的命令。

**修法**：

- `menu::TREE_CONTEXT_MENU`（`MENUS.len() + 3`，与正文 / 标签右键同一套弹出层机制）+
  `menu::tree_context_rows`：八项，四组（打开 / 剪贴板 / 系统 / 树），中间三分隔线；
- `app::open_tree_context`：落在侧栏面板里的右键先被它接管 —— 按 `tree_last_layout`
  的 `hit_test` 取目标行，记进 `run.tree_target`（按**路径**，F2-1 同一条理由），
  再 `open_tab_popup`；
- **空白 / 顶栏也有菜单**：那时没有目标，菜单里只有「刷新文件树」可用，其余七项
  带原因「先在文件树里右键选一项」——空白处右键是"我想重读目录"最自然的入口；
- `owning_root`：最长前缀匹配出目标所属的根（复制相对路径要用）。

**断言**：

- `menu::the_tree_context_menu_differs_for_file_directory_root_and_gap` —— 四种目标的
  可用态矩阵（空白 / 文件 / 目录 / 根）与两条禁用原因文案；
- `app::right_click_on_the_tree_never_moves_the_document_caret` —— 右键之后：不新开标签、
  **正文光标一个字节都没动**、选中项不变、`tree_target` 是正确的路径与所属根、弹出层
  真的打开、`menu_layer_open()` 为真（于是整个客户区都是箭头，含侧栏）；
- `app::right_click_on_the_tree_gap_opens_a_menu_without_a_target` —— 空白处右键：
  菜单开、目标为空、`sidebar_open` 为真。

文档同步：SPEC FR-6.1、用户手册 §4.3。

### F2-4 树行悬停提示：指针停住 700 ms 显示绝对路径

**症状**：树里只画名字。多根、同名文件、深层嵌套时，"这个名字到底在哪个根的哪个
子目录里"是这一行**唯一读不出来**的信息。

**修法**（仓库里原本没有任何 tooltip 基础设施，这一项顺手把最小的一层建起来）：

- `AppState` 新增 `tree_tips`（这一帧每行的矩形 + 文字，由 `refresh_tree` 算好）、
  `tooltip`（正在显示的提示）、`tooltip_hover`（停在哪一行、从哪一刻开始）；
- `app::tooltip_step` 是**纯函数**：不在行上 → 收起；同一行未满 700 ms → 继续等；
  满 700 ms → 显示（位置在指针右下 12/18 px，不盖住手）；换一行 → 重新计时；
- `WM_MOUSEMOVE` 里推进（按住左键时不算 —— 那是拖动 / 选字），`WM_MOUSELEAVE`
  收起；时间由 `GetTickCount64` 给，测试走 `update_tooltip_at` 注入假时钟；
- `view::draw_tooltip` 是**唯一不进 `Frame` 的绘制**（提示是窗口级的、跟着指针走，
  塞进 `Frame` 会让 12 处字面量都改）；自己在 `draw_frame` 之后补一次，颜色复用
  输入条那一对（`prompt_bg` / `prompt_edge`），文字 `status_fg`，过长 `DT_END_ELLIPSIS`；
- 夹边：指针在右下角时提示往左上翻（`min(w - box_w - 2).max(1)`），不会被窗口裁掉。

**断言**：

- `the_tooltip_waits_for_the_pointer_to_rest_and_restarts_on_another_row` —— 四条时间边界
  （0 / 差 1 ms / 满 700 ms / 换行重计 / 离开忘掉）；
- `hovering_a_tree_row_shows_its_absolute_path_after_the_delay` —— 真实树：`tree_tips` 里
  有 `…/notes.md` 的绝对路径，假时钟走到 700 ms 后 `tooltip` 出现，移出面板后收起；
- 两条像素：`the_tooltip_paints_a_bordered_box_with_text`（边框色 / 底色 / 文字墨迹）、
  `a_tooltip_near_the_corner_stays_inside_the_window`（右下角坐标仍整块可见）。

> 调试插曲：像素断言第一次全红，原因是主题色是 **COLORREF（BBGGRR）**，而
> `Canvas::at` 返回 RRGGBB —— 必须过 `rgb()`。这条坑仓库里早有 `rgb` 帮手，是我忘了用。

文档同步：用户手册 §4.3。

### F2-3 树排序：`tree.sort` / `tree.sort_dirs_first`（立即生效）

**症状**：已读层只有一个固定顺序（目录在前、名字升序），想倒着看（最新写的文件常在
后面）没有入口。

**修法**：

- `filetree::SortOrder { NameAsc, NameDesc }` + 两个进程级开关（与 `show_hidden` /
  `respect_gitignore` 同一条纪律：读目录时应用，改开关要先重建树）；
- `sort_entries_with(entries, order, dirs_first)` 是**纯内核**（参数化，测试不碰进程开关）；
  `sort_entries` 只是读开关再转调它；
- 设置页两项（`tree.sort` 枚举 `name` / `name_desc`、`tree.sort_dirs_first` 开关）+
  `apply_setting_live` 的两个分支（改完 `rebuild_tree_now`）+ 启动读取；
- **只提供真的会生效的两种顺序**：按 mtime / size 排序要 `mtime` / `len`，而
  `DirReader::read_dir` 的契约里没有它们 —— 摆一个「点了没反应」的选项比不摆更糟，
  这一条写进了 schema 注释。

**断言**：

- `filetree::sort_tests` 四条：升序（目录优先 + 大小写折叠）、降序（目录仍整体在前）、
  关掉目录优先后按名字混排、同名不同大小写仍确定性；
- `app::tests::changing_tree_sort_rebuilds_the_open_sidebar_in_the_new_order` ——
  侧边栏开着时把 `tree.sort` 改成 `name_desc`，树当场变成 `zulu.txt, alpha.txt`；
- `settings_schema::tests::apply_labels_are_stable` 补两个键的应用时机（漏了它就会 panic）。

文档同步：用户手册设置表（两行）。

### F2-2 树内过滤（`/`）：只筛已展开的行，一次目录都不读

**症状**：树里没有过滤 —— 一个展开了几百行的目录，想找其中某个名字只能自己扫。

**修法**：

- **纯逻辑** `filetree::filter_rows(rows, needle, max)`：大小写不敏感子串；命中项连同
  **祖先链**一起保留（否则一屏全是缩进乱掉的孤立文件名）；命中上限
  `FILTER_MAX_HITS = 500`，撞界如实标「已截断」，**截断只截命中**（没有命中的目录不会
  留下一棵空树）；
- **唯一行列表入口** `app::tree_view_rows(run, max)`：没有过滤时就是 `Tree::rows(max)`
  （与之前逐字节相同），有过滤时先线性化到 `TREE_FILTER_SCAN = 20_000` 行再交给
  `filter_rows`。绘制、点击、键盘导航、`←` 回父目录、选中解析**全部**改走它 ——
  「点到的行」与「看到的行」仍然只有一个来源；
- **输入条**：新增 `PromptKind::TreeFilter`（复用顶部输入条，IME / 退格 / `Esc` 全是现成的），
  树焦点下按 `/` 打开（带着当前过滤词便于修改）；字符变化经邮箱 `TreeFilterChanged`
  同步进 `run.tree_filter`（**边打边生效**）；`Enter` 保留并回到树，`Esc` 清空过滤；
- 顶栏标题追加 `· 过滤：片段（N 项，已截断）`；
- 选中项仍按**路径**落位（F2-1），但落位在**可见行**里算 —— 被过滤掉的行不会成为选中项。

**断言**：

- `filetree::filter_tests` 五条：命中带祖先 / 大小写与子串 / 空串不过滤 / 截断只截命中 /
  两个根各自保留根行；
- `app::tests::the_tree_filter_hides_rows_without_reading_a_directory` —— 输入 `.md` 之后
  可见行变成「根 + 两个 .md」，且 **`fs_reads` 增量 = 0**；`Esc` 清空后四行全回来。

文档同步：README 快捷键表、用户手册 §4.3。

### F2-1 树里的选中项改成「跟着路径走」，不再存行号

**症状**：`tree_selected` 只是一个**行号**。外部删掉排在前面的一个文件、或者折叠掉一个
上层目录，行序整体位移 —— 于是"选中的那一项"悄悄换成了隔壁那个，而用户以为自己选的是
同一个东西。刷新路径里原本有一段「先存路径、重读后再按路径找回」的补丁，但它只在
`refresh_tree_roots` 里，其它刷新路径（重建、切根、收起）都没有。

**修法**：

- `WindowRun` 增加 `tree_selected_path`：**路径是身份，行号是缓存**；
- 新增 `Tree::row_index_of(path)`：DFS 前序**只比路径、找到就停**，不给任何一行 clone
  `TreeRow`（2 万文件的目录下，这比 `rows(MAX).position(...)` 便宜得多）；
- 所有改选中项的地方（点击 / 键盘移动 / 定位 / 收起全部 / 打开侧边栏）统一走
  `set_tree_selection`（同时写路径与行号）；
- `refresh_tree` 里统一 `resolve_tree_selection`：路径还在 → 更新行号；路径没了 →
  夹紧行号并把身份改到那一行（不留悬空路径）；本来没选中 → 什么都不做；
- `refresh_tree_roots` 里那段"存档再找回"删掉 —— 它归 `resolve_tree_selection` 一处所有。

**断言**：

- `filetree::reveal_tests::row_index_of_agrees_with_rows_and_reports_missing_paths` ——
  逐行对拍 `rows()` 的下标（错一位就会选中隔壁），缺失路径返回 `None`（不许退回 0）；
- `app::tests::selection_follows_the_path_when_an_external_delete_shifts_rows` ——
  选中 `m.txt`（第 2 行）→ 外部删掉 `a.txt` → 走真实刷新 → 身份仍是 `m.txt`、行号变 1。
  旧代码上它红（行号 2 会指向 `z.txt`）。

### F1-6 拖侧栏右缘改宽度（松手写回 `sidebar.width`）

**症状**：侧栏宽度只能去设置页改。预览那边早就有「拖分隔条」，侧栏没有；而侧栏宽度是
最常被临时调的一格（看长路径 / 让出正文）。

**修法**（与预览分隔条同一套形状）：

- `sidebar_divider_hit`：树面板**右缘** ±4 dp 的竖带（几何来自上一帧真的画出去的
  `tree_last_layout`），`y` 必须落在面板里；
- `divider_cursor_at` 的增加一条 → `IDC_SIZEWE`；`apply_click` 按下即 `SetCapture` 开始拖；
- `WM_MOUSEMOVE` 里 `sidebar_drag` 分支**先于**扩选：这一次移动只改宽度、不碰正文；
- `sidebar_width_for_pointer`（纯函数）把指针 x 换成逻辑宽度，夹进
  `MIN_PANEL_WIDTH..=MAX_PANEL_WIDTH` 与「客户区一半」——**与设置页同一个夹紧点**；
- 松手（`WM_LBUTTONUP`）才写盘：`sidebar_divider_end` 走 `settings_store` 的同一个键，
  状态栏给「已保存 / 只对本窗口生效」。

**断言**：

- `sidebar_width_for_pointer_clamps_between_min_and_half_the_client` —— 五个边界
  （正常 / 拖出窗口左 / 超上限 / 窄窗口一半 / 200% 缩放）；
- `dragging_the_sidebar_edge_changes_the_width_and_writes_it_back` —— 拖 → 运行时宽度变
  → 松手后 `settings.txt` 里真的有 `sidebar.width=…`。

文档同步：用户手册 §4.3、README 的侧栏行。

### F1-5 `Ctrl+Alt+R`：在文件树里定位当前文件

**症状**：从 `Ctrl+P` / 项目搜索打开一个深目录里的文件之后，想在树里看它一眼，只能自己
从根一层层点开 —— 而且点错了还要收回来。树没有任何「展开到某条路径」的入口。

**修法**：

- `Tree::reveal(path, fs) -> Reveal { row, reads, error }`（纯逻辑）：
  取**最长前缀根** → 逐段核对每个组件是否真的在那层目录里 → 中间层 `intern` + 按需
  `toggle`（**只展开祖先链**，每层至多一次 `read_dir`）→ 线性化一次取行号；
- 边界：路径不在任何根下 = 「不在工作区里」；某一层没有那个组件 = 「<那一层>里没有 X」
  （这也覆盖「文件被 `.gitignore` 排除」—— 树里根本没有它）；深度超过
  `REVEAL_MAX_DEPTH = 64` 时**先判界再动作**（连第一层都不读）；
- `app::tree_reveal_active`：侧边栏没开就先 `toggle_sidebar`（否则按了键屏幕上什么都不变），
  成功后选中 + 滚入可见区 + 焦点进树 + 状态栏写「展开了 N 层」；失败时状态栏写清原因；
- 接线：`ScrollOp::TreeRevealActive`、`key_ops` 的 `Ctrl+Alt+R`、`Command::TreeRevealActive`
  （命令面板同源，`every_menu_accelerator_…` 交叉断言会核对键盘与命令表一致）。

**断言**：`filetree::reveal_tests` 七条（只展开祖先 / 第二遍零读 / 不在根下 / 缺组件停在
那一层 / 被 `.gitignore` 排除 / 定位到根本身零读 / 超深度先判界）+ app 级
`reveal_active_file_opens_the_sidebar_and_selects_the_row`。旧代码上全红（没有 `reveal`）。

文档同步：README 快捷键表、用户手册 §4.3。

### F1-4 树里标出「当前文件」那一行

**症状**：从 `Ctrl+P` / 项目搜索打开一个文件之后，树里看不出这个文件在哪一行 —— 用户
要在几十行里自己找。树只有一种底色（选中行），而「我指着的」与「我正看着的」本来就是两件事。

**修法**：

- `TreePanel` 增加 `current: Option<usize>`（活动标签那份文件在**这一帧行列表**里的下标）；
- `refresh_tree` 用新的纯函数 `tree_current_row(rows, active_path)` 按路径算它 ——
  找不到就是 `None`（无标题文档没有路径、祖先没展开、文件被忽略……都不猜）；
- 绘制：`current` 行先铺一层 `current_file_bg`（= 主题的 `selection_bg`），选中行随后
  覆盖 `current_bg`（= `current_line_bg`）—— 两者在五套主题里颜色都不同，且
  「选中」赢（它带着聚焦竖条，是用户此刻的操作对象）。

**断言**：

- `app::tests::the_current_tree_row_is_found_by_path_and_absent_when_unknown` —— 按路径命中、
  未知路径 / 无标题文档返回 `None`；顺带钉住「Windows 的 `Path` 比较把 `/` 与 `\`
  当同一个分隔符」；
- `view::pixel_tests::tree_panel_pixels_show_background_edge_and_row_ink`（加一条）——
  当前文件那一行必须画成选区档底色，**不是**选中行那一档（旧代码上没有这一层，必红）。

文档同步：用户手册 §4.3。

### F1-3 树里的 `Home` / `End` / `PgUp` / `PgDn` 与「`←` 退一层」

**症状**：焦点在树里时，`Home` / `End` / `PgUp` / `PgDn` 掉进正文分支 —— `Home` 会把
**正文光标**送到行首，而树里的选中项一动不动。结果列表与 Find All 早就补了翻页键，树没有。
另一个小毛病：`←` 在一个已经折叠的目录上是空操作（用户得自己往上挪）。

**修法**：

- `ScrollOp` 增加 `TreeSelectEdge(bool)`（首 / 末）与 `TreePage(i32)`（按一屏翻）；
  `key_ops` 的树分支接上四个键（正文分支不变）；
- 一屏行数来自 `tree_capacity` = `panel_rows(...)`，与绘制、命中同源 —— 200% 缩放下
  按一次 `PgDn` 不会只走半屏；
- 抽 `tree_select_row`：`↑↓` / 首尾 / 翻页 / 回父目录四条入口共用同一段「选中 + 滚入可见区」；
- `←` 的语义统一成「退一层」：展开着的目录收起、已折叠的目录与文件都回到父目录
  （`tree_parent_row` 找 `depth - 1` 的最近一个更早行，DFS 前序保证祖先一定在前面）。

**断言**：`app::tests::tree_home_end_page_and_left_to_parent_move_the_selection_only` ——
首尾 / 翻页 / 回父目录各走一遍真实入口，并断言**正文光标偏移量一个字都没变**；
旧代码上它红在两个地方（四个键走正文、`←` 空操作）。

文档同步：README 的键盘段、用户手册 §4.3。

### F1-2 树顶栏：标题 + `⟳` 重读 + `⊟` 全部折叠

**症状**：侧边栏顶部预留了一条顶栏（`refresh_tree` 把 `header_h` 传给 `panel_rows` /
`layout_in`），但 `draw_tree_panel` 只画行、`TreePanel` 连 `title` 字段都没有 ——
那一条在屏幕上是一块**空白**，点上去落到 `TreeHit::Gap` 被吞掉，什么也不发生。
而 `filetree` 模块文档的 ASCII 草图里明明画着 `│ 文件树 · F:\srcs\... │`。

**修法**：

- `TreeLayout` 增加 `header: Option<TreeRect>`（= 面板顶部到第一行之间那一条），
  `header_button_width()` 给出方形按钮宽（= 顶栏高）；
- `TreeHit` 增加 `Header(HeaderHit)`：`Title` / `Refresh` / `CollapseAll`，从右往左数；
- `TreePanel` 增加 `title`，`draw_tree_panel` 画标题（`DT_END_ELLIPSIS`）+ 两个方块按钮
  `⟳` / `⊟`；
- `app`：`tree_refresh`（= 监听器那条 `refresh_tree_from_disk`，保留展开/选中/滚动，
  状态栏回「文件树已重读」）与 `tree_collapse_all`（`Tree::close`，零 IO，选中回根）。

**断言**：

- `filetree::tests::clicking_the_header_or_below_the_last_row_is_not_the_body`（改写）——
  顶栏三个区域逐格命中，且**都不是行**；
- `filetree::tests::a_panel_without_a_header_has_no_header_hit_area` —— `header_height = 0`
  时第一行从 `y = 0` 起，不存在「点到看不见的按钮」；
- `view::pixel_tests::tree_panel_pixels_show_background_edge_and_row_ink`（加一条）——
  顶栏区域必须真的有墨迹（F1-2 之前这里是空白，断言必红）；
- `app::tests::tree_header_buttons_collapse_all_and_refresh` —— 两个按钮走真实函数入口：
  收起后只剩根行、选中回根、刷新不把折叠的根拉开。

文档同步：README 的文件树行、用户手册 §4.3。

### F1-1 文件树真的遵守 `.gitignore`（说过的终于做了）

**症状**：设置页 `tree.respect_gitignore` 的说明写着「文件树 / 项目搜索遵守 `.gitignore`
（逐级合并）；关掉后连被忽略的文件也能看到」，用户手册 §4.3 也这么写 —— 但
`filetree::read_layer` 只过滤**点开头**的隐藏项，`.gitignore` 一个字节都没读。
实测（`editor.exe --open-sidebar` + `PDC_DEBUG_TREE=1`，探针目录里 `.gitignore` 写着
`ignored/`）`rows_drawn=3` —— 根 + `ignored` + `visible.txt`，被排除的目录照样列出来。

**修法**：

| 环节 | 落点 |
|---|---|
| 规则解析 | 复用 `crate::gitignore::Gitignore`（与项目搜索同一份） |
| 规则来源 | `read_dir` 的结果里本来就含 `.gitignore`，**存在性判断零额外 stat**；有才读内容 |
| 逐级合并 | 每个 `Node` 存一份 `Arc<Gitignore>`（父级继承 + 本层叠加），子目录从最长前缀的祖先继承 |
| 开关 | `Tree` 建树时取一次 `traverse::respect_gitignore()` 的**快照**；改设置由 `app` 丢掉重建（侧边栏开着就当场重建，见 `rebuild_tree_now`） |
| 计数 | `FS_READS`（`read_dir`）与新增的 `CFG_READS`（配置文件）**分开**，铁律 2 的断言没被改弱 |

**断言**（`filetree::gitignore_tests`，六条，全部在旧代码上红）：

- `ignored_entries_are_hidden_by_the_root_gitignore` —— 被排除的目录/文件不在 `rows` 里；
- `gitignore_off_lists_everything_again` —— 关掉开关立刻回来，且**一个 `.gitignore` 都不读**；
- `nested_gitignore_reincludes_without_rereading_ancestors` —— 子目录的 `!keep.log` 能把它
  从父级的 `*.log` 里救回来，父级规则**不重读**（`cfg_reads` 增量恰好 1）；
- `a_directory_without_a_gitignore_reads_no_config_file` —— 没有就一次都不读；
- `the_gitignore_file_itself_stays_hidden_by_the_dot_rule` —— 隐藏项过滤没被新判据改坏；
- `expanding_a_directory_with_a_gitignore_still_reads_one_directory` —— 真 `RealFs` 下
  `FS_READS` 增量仍是 **1**、`CFG_READS` 增量 **1**（铁律 2 的回归）。

外加一条 app 级接线断言 `changing_respect_gitignore_rebuilds_the_open_sidebar`：
侧边栏开着时改设置，树当场按新判据重建，而不是空掉等用户按两次 `Ctrl+B`。

文档同步：README 的文件树行、用户手册 §4.3（原先那句「共用同一份判据」改成准确说法）。

### 光标验收脚本改成**按需**执行

`docs/verify-cursors.ps1` 会抢前台、把真实鼠标挪到指定坐标并点击客户区。它原来在任何
时候都能随手跑（文档里的用法也不带任何门），于是「跟着日常验证跑一遍」就等于打断正在
用电脑的人。

现在它**缺省什么都不做**：不加 `-OnRequest` 只打印一句怎么跑、以 0 退出，构建检查、
`Test-Path`、抢前台一步都不会发生。真正的检查要显式加 `-OnRequest`；`run.ps1 -Verify`
与 `cargo test` 都不含它。README 的「界面验收脚本」一节与 `CONTRIBUTING.md` 新增的
「按需脚本」表都写明：**只在用户报告光标 / 命中相关现象，或改动命中判据之后才跑**。

## [0.1.2] - 2026-12-08

### `auto_indent` 设置项接线（P1）

**症状**：`Ctrl+,` 设置页里 `auto_indent` 一直标着「未接线」，值一栏是「未实现」；
但 `Enter` 自动缩进**其实一直是开着的**（切片 D3 交付），用户没法关掉。设置页上那句
「Enter 自动缩进已实现；这个开关尚未接线」是诚实的，只是它指向一个**没有出口**的能力。

**修法**（照 `match_brackets` 已走过的同一条路）：

| 环节 | 落点 |
|---|---|
| schema | `settings_schema::SPECS` 新增 `auto_indent`（`Bool`，默认 `true`，`Apply::Live`） |
| 启动 | `app::startup_prefs` 读 `auto_indent` → `autoindent::set_enabled` |
| 运行时 | `apply_setting_live` 收到 `("auto_indent", Bool(on))` → 翻开关 + 状态栏回一句 |
| 编辑路径 | `editor::newline` 改调 `autoindent::plan_with(autoindent::enabled(), …)` |
| 设置页 | 从 `planned(...)` 改成 `add_raw(...)`：显示「开 / 关」与来源，可 `←→` 改、可恢复默认 |
| 显示名 | `settings_page::display_value` 增加 `auto_indent` → 「开 / 关」（提交时状态栏也用这个） |

纯逻辑侧新增 `plan_with(enabled, ctx)` 与 `plain(ctx)`：`plan()` 仍是纯函数，开关只在
`plan_with` 这一处分叉，所以「缩进怎么算」照样能脱离开关单测。开关本身是
**线程局部**的（不是 `static AtomicBool`）：编辑只在 UI 线程，而 `cargo test` 每个
测试一个线程 —— 进程级静态量会让「关掉自动缩进」的测试污染并行跑的其它 `Enter`
测试（实测踩过一次，见 `autoindent.rs` 的注释）。

**断言（三条，分别钉在不同层）**：

- `autoindent::with_the_switch_off_enter_inserts_only_the_eol` —— 关掉时只插 EOL、
  光标落在行首，且 EOL 跟着文档走（含 CRLF）；
- `editor::enter_with_auto_indent_off_inserts_a_bare_newline` —— 走真实入口
  `Editor::newline`，关掉不缩进、开着的对照仍然缩进；
- `app::settings_edit_auto_indent_toggles_the_enter_behavior_and_persists` —— 设置页
  搜到这一项 → 改值 → 开关翻掉 → 写回 `settings.txt` → 「重启」（同一份文件重读）
  仍是关。

文档同步：README 的「设置页可改」计数 55 → **56**、`auto_indent` 不再列为未接线、
用户手册 §8.3 的表格行与「已知边界」第 16 条改写、`research/SETTINGS-PLAN.md` 的
默认值（`false` → `true`）与状态一并更新。

### 「落盘模式」口径统一：界面不再声称一个不存在的模式（P1）

**问题**：`> 2 GiB` 的文件状态栏显示 `[落盘模式]`，而代码里**没有任何落盘路径**
（超大文件照样是 mmap + 有界读取）。同一个程序里 `--help` 的「还没有的功能」却明写着
「落盘模式」未实现 —— 一句是谎话，一句是真话。

**修法**：标记改成 **`[超大文件]`**，只陈述「这个文件很大」这一个能确定的事实。
`OverSizeMode::Spill` 与 2 GiB 阈值**原样保留**（FR-1.7 的分类判据没变，将来真做落盘
时只需把标记改回来）。为什么不在这一批把落盘做掉：落盘模式的接口（谁的写入走磁盘、
要不要 fsync、崩溃后怎么恢复）必须与撤销栈一起设计，单独实现会返工。

**断言**：`conformance::spill_flag_states_the_size_and_never_claims_a_spill` ——
超大文件的标记必须恰好是 `[超大文件]`、且**不含「落盘」二字**；改回 `[落盘模式]`
就会红。原有 `flags_are_independent_slots` 的两处字面量同步更新。

文档同步：README 两处、用户手册三处、SPEC 的 FR-1.7 行与「未达成项」表。

## [0.1.1] - 2026-12-08

### 修复：菜单展开时鼠标仍是文本光标

**症状（用户报告，2026-12-08）**：点开「文件」菜单后，指针移到菜单项上仍然是 I-beam
（文本光标）而不是箭头 —— 看起来像「我指着『保存』，鼠标却像在正文里选字」。

**根因**：`cursor_is_ibeam` 的白名单（2026-12-04 那七条里的「非编辑区域也是文本光标」）
排除了侧栏 / 预览 / minimap / 滚动条 / 行号槽 / 设置页 / 关窗对话框，**唯独没有排除菜单
弹出层**。而弹出层画在**正文之上**（锚点是菜单栏下缘，落在 `chrome.body` 里），落点同时
满足「正文条带 ∩ 文字列」这两条几何判据，于是答案是 I-beam。

**修法**：`WM_SETCURSOR` 在判 I-beam / 分隔条**之前**先问 `menu_layer_open()`：菜单层开着时
（菜单栏下拉 / 标签右键 / 正文右键 / 溢出列表 / `Alt`·`F10` 之后的菜单栏焦点），**整个
客户区**都是箭头。

判据用**焦点**而不是「点在弹出层矩形里」，两条理由：

1. **点击语义**：`menu_click` 在菜单层开着时吞掉**所有**点击 —— 点在弹出层外只是收起菜单，
   光标不会落到正文（`PopupHit::Outside`）。既然点不动正文，光标就不该暗示「这里能选字」；
   分隔条同理（拖不动）。
2. **刚打开的那一帧**：`popup_last_layout` 是**上一帧**画出去的镜像，菜单刚展开时它还是空的
   （`PopupLayout::default()`）。按矩形判会在这一帧答「不是菜单」，按焦点判与绘制同源
   （`focus != Document` ⟺ 这一帧有菜单层），不会晚一帧。

**断言**：
- 单测 `an_open_menu_layer_answers_the_arrow_cursor_everywhere`：`Document` / `MenuBar` /
  `Popup`（含标签右键 / 溢出列表 / 正文右键三个哨兵菜单号）四种焦点态；
- 单测 `overlays_hide_the_text_cursor`：白名单的**状态那一半**逐块喂（文件树 / 快速打开
  候选列表 / 输入条）；
- 真窗口取证：同一个指针位置，**修复前** `menu=true ibeam=true`（→ I-beam，截图与
  `GetCursorInfo` 双证据），**修复后** `menu=true` 直接走箭头；收起菜单后正文回到 I-beam。
  取证手段是临时脚本（`GetCursorInfo` + 光标位图指纹，判形状而不是判句柄）加一条新的
  诊断通道 `PDC_DEBUG_CURSOR=1`（应用自己把菜单层 / 分隔条 / I-beam 三条判据打到 stderr，
  已进用户手册的 `PDC_DEBUG_*` 表）；
- 顺手修掉一处**悬空的文档注释**：`/// 窗口过程。` 那一段原本贴在 `cursor_is_ibeam` 头上，
  现在回到 `wnd_proc` 上。

### 顺带修掉同一类缺口：快速打开 / 命令面板的候选列表也是 I-beam

排查时把 `cursor_is_ibeam` 的白名单逐条对了一遍：它排除了侧栏 / 预览 / 右栏 / 行号槽，
**漏了候选列表**（`QuickLayout::popup`）—— 指针滑到「快速打开」的候选行上同样是文本光标，
而那里点击是「选中这一条」不是「放光标」。现在白名单里加上了它，**输入条那一行仍然保留
I-beam**（那里真的能选字改查询词）。

同一处还做了一次小重构：白名单的**状态那一半**从 `cursor_is_ibeam` 里拆成不碰 `HWND` 的
`overlay_hides_text(&AppState, x, y)`。几何那一半（`CursorGeometry` / `ibeam_in_geometry`）
2026-12-04 就已经可单测了，状态那一半此前只能开真窗口人眼看 —— 现在两块都能断言。

### 界面验收：光标语义有了可重复的真窗口脚本

新增 `docs/verify-cursors.ps1`：起一个真窗口，按 `PDC_DEBUG_CURSOR=1` 读应用自己报出的
每条 `WM_SETCURSOR` 判据（菜单层 / 分隔条 / I-beam），再逐点对照**手写期望**。18 项覆盖：

| 场景 | 断言 |
|---|---|
| 正文 / 行号槽 / 菜单栏 / 工具栏 / 状态栏 / 标题行 | 只有正文文字列是 I-beam |
| 文件树侧栏（`--open-sidebar`） | 面板里箭头、右边正文是 I-beam |
| 菜单层（点开「文件」） | 弹出层里 `menu=true`、盖住的正文也是 `menu=true`，收起后回到 I-beam |
| 快速打开（转到 → 快速打开） | 输入条保留 I-beam、候选行不是 |
| 设置页（工具 → 设置…） | 模态页面整块都不是文字 |
| 大纲（查看 → 大纲）/ 预览（查看 → 预览，native 引擎） | 面板里箭头、左侧正文是 I-beam |

面板一律用**鼠标点菜单**打开（坐标由 `chrome.rs` / `menu.rs` 的常量算出），因为远程桌面上
注入的 Ctrl/Shift 组合键并不可靠（实测 F6 / Ctrl+F / Ctrl+P 全部没反应，而鼠标与 `Alt+F` 正常）。
README「一键脚本」后面新增一节说明它。

### 清理：测试档零警告

`cargo test --workspace` 之前有 **24 条警告**，全部在 `projectdocs-shell` 的测试构建里：

- **8 条是测试代码自己的毛病**：`let mut run` 从未使用（真的白造了一个 `WindowRun`）、
  `menu.rs` 的「冻结上下文」测试改了 `c` 之后再也没读过它（断言没真正对比活/冻两份）、
  `editor\tests.rs` 造了一个从未使用的 `Fixture`。后者已删，前三处改成语义正确的写法 ——
  `menu` 的那条现在**同时断言**「活上下文已经变了、冻结的那份没变」。
- **16 条是「只用一条属性养着」的辅助**（`#[cfg_attr(not(test), allow(dead_code))]`，
  即发布档被放行、测试档现行）：`Page::is_contiguous`、`close::Layout::button`、
  `fold::Unit::hidden_rows`、`Folds::{prefix,is_head,reveal_ancestors}`、`Plane::{len,is_empty}`、
  `preview::{Kind::is_multi_line, Inlines::is_empty, Flow::row, BlockSource::total_lines,
  Layout::{is_visible,body_right}}`、`visual::Map::rows`、`webpreview::url::Target::url`、
  `OutlineState::{folded,folds}`。它们统一改成无条件 `#[allow(dead_code)]` 并保留原有说明
  （「留着当诊断 / 测试入口」），另外删掉两个**确实没有调用者**的测试专用函数
  （`bold_fallbacks_for_test` / `t3_probe_load`）。

于是 `cargo build --release`（`run.ps1 -Verify` 检查的那一档）与 `cargo test --workspace`
**都是零警告**。

### 验收与已知未达项

`run.ps1 -Verify`：① 构建零警告 ✅、② **2749 passed / 0 failed** ✅、③ 9 项基准硬断言全部 ✅。

**T3（`main` → 可输入，预算 120 ms）未通过**：本机实测 **146–201 ms**（5 次采样）。用
v0.1.0 的同一份代码在同样条件下复测是 **149–175 ms**，两者区间重叠 —— 这是**既有状态**，
不是本次修复引入的。**阈值一个字没动**；后续需要单独做启动路径排查与复基线（`README` 里
的 T1/T2/T3 数字同样还是 C21/C22 的历史值）。

## [0.1.0] - 2026-12-04

### 文档与发布

- 首个 GitHub 公开版本；提供 Windows x64 便携版与当前用户安装版 ZIP、SHA-256 校验、版本发布说明及 Windows CI/Release 工作流。
- GitHub 首页改为下载、真实截图和快速上手优先；用户手册补齐两种发行包、文件关联/UserChoice、WebView2 预览、工具菜单、设置页和命令面板说明。
- 更新主窗口、文件菜单、工具菜单、设置与命令面板等真实截图，新增可重复执行的 `docs/capture-screenshots.ps1`。
- 修正手册中「没有 WebView」、菜单/工具按钮数量、设置项计数、预览设置乱码、标签 tooltip 和侧栏键盘导航等过期描述。
- 补齐 MIT OR Apache-2.0 双许可证、贡献指南、安全说明与发布指南；明确正式包暂无 Authenticode 签名。

### 修复：七条界面细节（用户报告的 2026-12-04 清单）

七条都是**用户实际看到的现象**，逐条给出根因与可执行断言：

- **菜单的第一个菜单项总像被选中**：`MenuState::open_popup` 一打开就把 `highlighted`
  设成第一个可用项，而绘制层把 `highlighted` 无条件画成 `chrome_active_bg`。于是
  **鼠标点开菜单时**第一项也是「选中态」，且 hover 到别的行时两行同时亮着。
  现在多了一格 `MenuState::highlight_shown`：键盘路径（`Alt` / `F10` / 助记键 / `↑↓` /
  `Home` / `End`）置真，鼠标点菜单栏 / 右键菜单 / 溢出列表置假，鼠标一动就让位。
  绘制侧 `PopupStrip::highlighted` 从 `usize` 变成 `Option<usize>`（`None` = 不画）。
- **窗口四周有一圈白边、操作后有时消失**：客户区擦除、DWM 框架与激活重绘三处一起修。
  `WM_ERASEBKGND` 现在**真的**用当前主题正文底色填充失效区；modern 模式接管
  `WM_NCPAINT` 与主题 caption/frame 绘制，`WM_NCACTIVATE` 用 `lParam=-1` 更新激活状态而
  不重画系统边框。DWM 侧设置主题边框色、直角与 `DWMNCRP_ENABLED`，并调用
  `DwmExtendFrameIntoClientArea` 只保留顶部 1 px 框架用于阴影，消除 thick frame 留下的
  浅色玻璃带。首帧显式 `RedrawWindow` 覆盖整窗；合成状态变化时重新应用。保留
  `WS_THICKFRAME`，真实拖动四边仍走系统原生缩放。
- **看不到设置面板、也不知道怎么切主题**：设置页此前只有 `Ctrl+,` 一个入口，菜单栏里
  一项都没有。新增第 7 张顶级菜单 **`工具(T)`**（`设置…` = 新命令 `Command::OpenSettings`，
  `循环主题` = 与「查看」同源的 `Command::NextTheme`），菜单 / 命令面板 / 快捷键三处同源；
  设置页 `theme` 行的「（重启）」标记去掉（它从 P2 起就是 `Apply::Live`，改完立刻换色）。
  菜单栏从 6 项变 7 项，`bar_layout` / `MENUS` / 像素断言按 `MENUS.len()` 计数。
- **非编辑区域也是文本光标**：`cursor_is_ibeam` 旧判据只看 `y`（正文那一条带），
  于是侧栏 / 结果列表 / 大纲 / 预览 / minimap / 滚动条 / 行号槽上全是 I-beam。
  现在判据是「正文条带 ∩ 文字列」，并逐块排除盖在正文上的面板与右栏（几何取
  **上一帧真的画出去**的那些镜像）。纯几何部分抽成 `CursorGeometry` + `ibeam_in_geometry`
  以便单测（`ibeam_covers_the_text_columns_only`）。
- **从右往左划字选中会「不跟手」**：三条一起修。① `WM_MOUSEMOVE` 每条都投
  `ClickAt{drag}` **和** `TabDragMove`，而后者不可合并 —— 于是「连续拖动只留最后一条」
  的合并优化被整个废掉，鼠标一快选区就追不上；现在只在**真的在拖标签**时才投
  `TabDragMove`。② 落点没变（同一个字符）时直接返回，不再重排一屏。③ 拖动时侧栏
  （树 / 结果 / 大纲 / Find All）与标签栏**不再吞掉**落点 —— 旧实现里指针一越过正文左缘
  进入侧栏，选区就当场停住（左拖专有的症状）。
- **滚轮方向和 Windows 直觉相反**：`GET_WHEEL_DELTA_WPARAM` 向前滚是**正数**，而
  `ScrollRequest::Lines` / 侧栏 / 结果 / 大纲 / 预览 / 设置页 / `Shift+滚轮` 的约定是
  「正 = 朝内容尾走」。`wheel_request` 与 `wheel_lines` 各补一次符号翻转（新增纯函数
  `wheel_scroll_direction`，单测 `wheel_steps_are_flipped_back_to_scroll_convention`）；
  `Ctrl+滚轮`（缩放）**不**翻 —— 向前滚仍然是放大。设置页的滚轮方向随之统一到同一条约定。
- **编辑区与预览无法调整比例**：新增可拖动的分隔条。预览面板**左缘** ±4 dp 内按下即进入
  `preview_drag`（抢鼠标捕获），移动时按「客户区宽 − 指针 x」换算宽度（夹在
  240–900 v96），`refresh_preview` + `refresh_minimap` + `rebuild_live_for_split` 重排，
  松开时把 `preview.width` 写回设置并在状态栏说明（写不进去就明说「只对本窗口生效」）。
  光标在那条线上是 `IDC_SIZEWE`（双视图分栏线是 `IDC_SIZENS` / `IDC_SIZEWE`）。纯换算
  `preview_width_for_pointer` 单测覆盖五个边界。

### 新增：Web 预览（ROADMAP 切片 G / §4.7）

- **纯预览页（切片 G3）**：`Ctrl+Shift+Alt+V` / 查看菜单「纯预览页」/ 命令面板把当前
  Markdown / HTML 切到**全窗只读预览** —— 正文、侧栏、标签栏、状态栏让位，标题栏写
  「纯预览：文件名 · 2/5 · 引擎 · Esc 退出」。`Esc` 退出并回到原标签 / 光标 / 滚动；
  不改文档、不进会话、不产生脏状态。本地链接进入目标文档的纯预览并**压栈**，
  `Alt+←` / `Alt+→`（焦点在页面里时由注入脚本转成 `pdc:nav:back/forward`）前进后退，
  `#锚点` 只跳不压栈，外链仍两次确认，`file://` / 远程 / 越界仍拒绝且**理由写标题栏**；
  栈 ≤ 32 页、位置常显。入口还包括文件树 `Shift+单击` 与快速打开 `Alt+Enter`。
  运行时不可用 / 超阈值时回退**自绘全窗**（`preview::layout_full`，复用 E3 面板几何与
  `preview.width`，不新增布局常量）并在标题栏给原因；自绘回退下 HTML 链接目标会被拒绝。
  纯逻辑 `webpreview/pure.rs`（导航栈 / 链接分类 / 锚点 / 上界 / 标题栏）**9 条**单测；
  app 级 `g3_app_tests` 7 条 + 像素验收
  `pure_preview_covers_the_editor_and_hides_tabs_sidebars_and_status_bar`。
- **纯逻辑层** `crates/shell/src/webpreview/`（零 Win32）：
  - `html.rs`：`pulldown-cmark 0.13` 的**事件流** + 自己的序列化器 —— 块级元素写
    `data-source-line`（1 基缓冲行号）、标题写 GFM 式 slug `id`、GFM 任务列表 / 删除线 /
    表格；**Markdown 原始 HTML 一律转义**；链接 / 图片经 `url::resolve` 定性之后才写
    `href` / `src`，`javascript:` / `data:` / `file://` / 远程图片 / 越界目标降级为文字。
  - `url.rs`：`pdc://file/<路径>` 与页面形 `http://pdc.file/<路径>` 的**唯一**换算点；
    工作区**任一根**内才服务，`..`（含 `%2e%2e`）/ UNC / `file:` / 未知协议一律拒绝；
    大小写不敏感的根前缀判定（`C:\work2` 不在 `C:\work` 内）。
  - `policy.rs`：引擎 `auto / webview / native`、**唯一**的回退判据 `decide`
    （native 优先 → 运行时缺失 → 字节阈值 8 MiB → 行数阈值 20 万）、CSP 常量、导航白名单；
    阈值可配（`preview.web_max_mb` / `preview.web_max_lines`）。
  - `runtime.rs`：WebView2 运行时检测 —— 注册表 `pv`（HKLM WOW6432Node / HKCU）+ 安装目录；
    **纯判据** `classify`（空串 / `0.0.0.0` 视为卸载残留，数字版本取最高），`probe` 才碰 Win32。
  - `ipc.rs`：页面 → 宿主的**白名单**消息（`pdc:ready` / `pdc:esc` / `pdc:scroll:行:百分比`）、
    宿主注入脚本、正文 → 预览的滚动脚本、`SyncGuard`（350 ms 回声时间窗）。
  - `events.rs`：页面事件的邮箱（`WM_APP+4`）+ 活页面 / 创建计数（G4-b 的断言读它）。
  - 共 **69 条**单测，模块文档带「红法」表。
- **`wry` 宿主** `crates/shell/src/webview_host.rs`：`WebPreviewBuilder` 的封装 ——
  `with_devtools(false)` / `with_permission_handler(Deny)` / `with_new_window_req_handler(Deny)` /
  下载拒绝 / 导航白名单 / 自定义协议处理器（`pdc://file/…` 只服务根内文件，响应带 CSP 头）/
  注入脚本 + IPC；用户数据目录在 `%LOCALAPPDATA%\ProjectDocs\webview`。**只在首次打开预览时创建**。
- **接线**：`Ctrl+Shift+V` 支持 Markdown 与 HTML；① 引擎决策 → 建 WebView → 失败回退自绘并
  在状态栏给原因；关闭预览 `Drop` 销毁页面、清共享 HTML、活页面计数归零；`WM_SIZE` 后由
  `refresh_after_resize → refresh_preview → set_bounds` 跟随；正文 → 预览按视口顶行、
  预览 → 正文按 `data-source-line` 双向同步（`preview.sync_scroll` 可关）；外部链接
  **两次确认**后才 `ShellExecuteW` 交给系统浏览器。
- **设置**：`preview.engine`（枚举，缺省 `auto`）、`preview.web_max_mb`（1–64，缺省 8）、
  `preview.web_max_lines`（10000–2000000，缺省 200000）进 schema + 设置页 + README/USER-MANUAL；
  改完立即生效（预览开着就重建一次）并原子写回。可改项 52 → **55**。
- **依赖**：`wry =0.56.1`（Windows 上仅 WebView2，`default-features = false`）+
  `pulldown-cmark =0.13.6`（`default-features = false`，不启用它的 `html` 特性）；
  `Cargo.lock` 已固定。新增 `Win32_System_Registry` / `Win32_UI_Shell` 两个 windows feature。
- **启动预算**：WebView 不进首帧 / 索引 / 搜索路径；新增启动断言
  `the_startup_path_never_creates_a_webview`，`the_startup_path_*` 五条继续绿。
- **实测（WebView2 158.0.4370.45）**：用户数据目录默认
  `%LOCALAPPDATA%\ProjectDocs\webview`；**第一次创建失败会自动再试一次 WebView2 默认目录**
  （实测「exe 在 F:、数据目录在 C:」时只有默认目录能成功 —— 两次尝试都失败才回退自绘并
  把两条原因写进状态栏）。真实创建 / `navigate_html` / `scroll_to_line` / `Drop` 后活页面归零
  由 `#[ignore]` 的手动测试 `real_webview_creation_then_destruction_returns_to_zero` 证明
  （`cargo test -- --ignored real_webview`）。

### 新增：打印 / PDF / 文件摘要（ROADMAP 切片 F4 / §4.6）

- **纯逻辑层** `crates/shell/src/print.rs`（零 Win32）：`Paper`（A4 210×297 mm /
  Letter 215.9×279.4 mm，驱动不报页面时兜底）、`MarginPreset`（20 mm / 10 mm /
  宽 30+25 mm）、`Settings`（字号 6–18 pt、页眉 / 页脚 / 行号开关）、`Metrics`、
  `geometry`（内容矩形、页眉页脚矩形、两条 1 px 分页线、行号槽、每页行数 / 列数）、
  `Range` / `Requested`（全部 / 选区 / 1 基页码范围）、`plan`（页数 =
  `max(1, ceil(行数 / 每页行数))`）、`Plan::page_rows` / `footer_text` /
  `header_text`、`PageContent` / `LineSource` / `page_content`（**只读这一页的行**）、
  `fit_line`（Tab 展开、CJK 2 列、截断加 `…`、**不折行**）、`Outcome` /
  `status_text`（取消 / 失败 / 无打印机 / 已发送），以及三条上界
  `MAX_PAGES = 500` / `LINE_BYTE_CAP = 8 KiB` / `UNINDEXED_MAX_LINES = 200_000`。
  17 条单测 + 模块文档的「红法」表。
- **文件摘要** `crates/shell/src/summary.rs`（零 Win32、零 `Document`）：`Source`
  trait（字节数 / 行数 / 有界前缀）、`collect`（**只读前 1 MiB**，截断标
  `truncated`）、`count_text`（字符不含 CR / LF；词按 Unicode 空白切分，CJK 表意
  文字 / 假名 / 谚文**按字计词**，CJK 标点当分隔符）、`Summary::status_text`
  （行 → 字符 → 词 → 字节（含 / 不含 BOM）→ 只读 / 脏 → 截断说明）。按文档编码
  解码（UTF-16 / GB18030 也正确），截断落在多字节字符中间时不产生多余替换字符。
  8 条单测 + 「红法」表。
- **GDI 薄层** `view::draw_print_page`：把一页画进**任意** DC（打印机或内存 DIB）：
  铺白纸 → 页眉文字 → 页眉线 → 正文（可选行号槽，右对齐数字）→ 页脚线 → 页脚
  `第 N / 共 M 页`（右对齐）。坐标全部来自 `print::Geometry`，绘制层不自己算；
  `view::print_metrics` 用 `GetDeviceCaps`（页面 / DPI）+ `GetTextMetricsW`（行高 /
  字宽）填 `print::Metrics`。打印固定黑白。
- **平台层** `projectdocs_platform::print_dialog`：`PrintDlgW`（`PD_RETURNDC`，没有
  选区时 `PD_NOSELECTION`），把 `Flags` 翻译成 `PrintRange::{All,Selection,Pages}`，
  从 `DEVNAMES` 读打印机名字；`PrintJob` 封装 `StartDocW` / `StartPage` / `EndPage` /
  `EndDoc`，**`Drop` 里 `AbortDoc`**（提前返回 / 失败不会堵住打印队列），最后
  `DeleteDC`。取消（`CommDlgExtendedError == 0`）与没有打印机（`PDERR_*`）分开。
  新增 `Win32_Storage_Xps` / `Win32_System_Memory` 两个 feature（前者只是 Windows
  SDK 把 `StartDocW` / `DOCINFOW` 归在 XPS 模块下，不引入 XPS 功能）。
- **入口**：`Command::Print`（`Ctrl+Alt+P`、**文件 > 打印…**、命令面板）与
  `Command::DocumentSummary`（`Ctrl+Alt+I`、命令面板、**点状态栏的字节段**）。
  **不抢 `Ctrl+P`**（快速打开）；文件菜单 14 → 15 项（菜单上界 15 同步）；
  摘要**不进主菜单**（`menu::tests` 断言这一点），两个入口同源。
- **打印不改文档**：只读 `Document::read_range` / 行索引 / 选区，不调用任何编辑
  方法；`printing_a_page_does_not_touch_the_document` 断言脏 / 版本 / 字节数 /
  撤销深度 / 读量。
- **设置**：新增 `print.paper` / `print.margins` / `print.font_size` /
  `print.header` / `print.footer` / `print.line_numbers` 六项（`Apply::Live`，
  设置页「文件与编码」分类可改，下一次打印生效）。
- **验收**：纯逻辑 **25 条**（`print` 16 / `summary` 9）、app 级 **6 条**
  （摘要与文档同源且不脏、8 MiB 文件只读 1 MiB + 一个光标行窗口、打印一页不改
  文档、六个 `print.*` 键映射、键位不抢 `Ctrl+P`、状态栏字节段打开摘要）、
  菜单 / 命令表同源 **2 条**、内存 DIB 像素 **5 条**（页眉 / 正文 / 页脚 / 两条
  分页线、边距留白、第 2 页行范围、行号槽、空文档），设置页 / schema 既有遍历
  测试覆盖六个新键。
- **边界（如实列出）**：打印走系统对话框与系统驱动（纸张由驱动决定，`print.paper`
  只是兜底）；固定黑白、不印语法高亮；**长行截断不折行**；单次 ≤ 500 页、每行
  ≤ 8 KiB、无行索引且 > 20 万行拒绝；PDF 不是内置导出器（走
  「Microsoft Print to PDF」）；摘要只统计前 1 MiB（字符 / 词数是下界），显示在
  状态栏描述槽（约 20 秒），**没有独立摘要面板**；没有「打印当前页」菜单项
  （用系统对话框的页码范围）。

### 新增：主题导入 / 导出（ROADMAP 切片 F3 / §4.6）

- **纯逻辑层** `crates/shell/src/theme_import.rs`（零 Win32、零第三方依赖）：自带极简
  **JSONC** 解析器（注释、尾逗号、BOM、`\uXXXX` 代理对、嵌套深度 ≤ 64），把 VS Code
  的 `name` / `colors` / `tokenColors[].scope` / `settings.foreground` / `fontStyle`
  映射成 `Theme { syntax: Colours, ui: UiColours }`。`style_for_scope` 的规则表
  **具体在前、通用在后**（`keyword.operator` 不被 `keyword` 抢走），常见 scope 覆盖
  comment / keyword / string / number / function / type / constant / variable / operator /
  punctuation / tag / attribute / heading / link / emphasis；同一语义色**后写覆盖先写**。
  界面色用一张 `UiField` 表（27 个键）同时服务导入与导出，`window_close_hover_bg`
  固定 Windows 关闭红、不导入也不导出。
- **降级可见**：未知 scope **计数 + 最多 8 个示例**（状态栏「忽略了 N 个 scope」）；
  没写的界面色 / 语法色沿用**当前主题**；前景与背景三通道和差 < 200 时回退到当前主题
  的该色、再不行取黑/白，计入 `repaired_colours`。`settings.background`（没有逐 token
  底色）、普通 token 的粗/斜/下划线/删除线字形只计数并报告。`tmTheme`（plist）**明确
  不支持**，错误消息里直说。
- **上界与失败**：文件 **≤ 256 KiB**、`tokenColors` **≤ 2000 条**、单个 scope
  **≤ 200 字符**；超限 / 非 JSON / 没有 `tokenColors` / 颜色非法 / scope 全不认识都
  **拒绝整个文件**，当前主题一个字段都不改，原因进状态栏（`import_theme_from` 只在
  `Ok` 分支写 `AppState`）。
- **导出**：`export` / `write` 写 `name` / `colors` / `tokenColors` 的严格 JSON，可再次
  导入（`export_round_trips_to_the_same_theme` 逐字段对拍）；系统「另存为」对话框过滤器
  优先 `.json/.jsonc`，写失败可见。
- **入口**：`Command::ImportTheme` / `ExportTheme` 进命令表；菜单 **查看 > 导入主题…**
  与 **文件 > 导出主题…**、命令面板「导入主题… / 导出当前主题…」同源；设置页 `theme`
  行的说明指向它们。查看菜单从 14 项到 15 项（弹出层高度 381 px < 400，菜单上界测试
  同步到 15）。
- **持久化（二选一：导入即临时生效）**：不写 `settings.txt` 的 `theme`、不写主题缓存；
  `AppState::custom_theme` 只是当前窗口的覆盖层，状态栏档位前缀显示 `[导·…]`；`F6` /
  设置页换内置主题会清掉它；重启后按 `PDC_THEME` > `theme` > `dark` 重新解析，导入主题
  消失。README / USER-MANUAL 的「不能干什么」写明这一条。
- **验收**：纯逻辑 **12 条**（映射 / 忽略计数 / 缺色回退 / 不同失败原因 / 三条上界 /
  导出往返 / 背景与字形报告 / 对比度修复 / 严格 JSON / JSONC / 文件 IO / scope 规则）、
  app 级 **5 条**（导入立即生效 + 状态栏计数、失败不改、`F6` 丢弃、重启丢弃、导出再导入
  + 写失败可见）、菜单 / 命令面板同源 **1 条**、内存 DIB 像素 **1 条**（注释 / 关键字 /
  字符串 / 正文色真的落像素，旧主题色消失）、conformance **1 条**。
- **边界（如实列出）**：只支持 VS Code `tokenColors` JSON/JSONC；`tmTheme`、alpha、
  逐 token 背景色、普通 token 的字形样式不做；导入是临时覆盖层，不跨重启；主题里没写的
  界面色沿用当前主题（可能与新正文底形成混搭，但对比度修复保证可读）。

### 新增：缩放 / 全屏 / 专注模式（ROADMAP 切片 F2 / §4.6）

- **纯逻辑层** `crates/shell/src/zoom.rs`（零 Win32）：档位表 `LEVELS`（80%–200%、
  步进 10%、13 档）、`Level`（`step` / `at_limit` / `level_for_percent` 吸附）、
  `zoom_metrics`（`round(base × pct / 100)`，字号夹 8–32、行高夹 12–48 ——
  `view::FontMetrics::clamped` 也读同一组常量）、`limit_reason`（撞界的可见原因）、
  `status_text`（`缩放 120%（字号 18 px · 行高 24 px）`）与进程级基准 / 档位。
  7 条单测 + 模块文档的「红法」表。
- **纯逻辑层** `crates/shell/src/viewmode.rs`（零 Win32）：`State`（全屏 / 专注可组合）、
  `chrome_rows`（`modern` 全屏 / 专注只留标题行；`classic` 恒为 `NONE`）、
  `status_bar_visible`（专注藏、全屏留）、`tab_strip_visible` / `left_sidebars_visible`、
  `menu_available`、`escape_target`（**先专注、后全屏**）、`Placement` /
  `enter_fullscreen` / `exit_fullscreen`（记住并**逐项**还原普通矩形 / 最大化 / 样式位）、
  `borderless_style`（去 caption / 边框 / 系统按钮，留 `WS_POPUP | WS_VISIBLE`）。
  8 条单测 + 「红法」表。
- **Ctrl+滚轮缩放**：`WM_MOUSEWHEEL` 在设置页拦截之后接 `Ctrl`，一格一档（触控板
  分数格用独立的 `zoom_wheel_accum` 累积）；`Ctrl+=` / `Ctrl+-` / `Ctrl+0` 同源。
  每次缩放：算生效度量 → **一次** `Store::set_many` 原子写回 `font.size` +
  `font.line_height`（失败则运行期不变、状态栏说明）→ 装 `view::set_font_metrics`
  → `refollow` 重排一屏 → 状态栏短暂显示百分比 → 整窗重绘。光标 / 选区 / 命中 /
  软换行 / 折叠 / 滚动条 / minimap 全部读同一份度量。**行号槽字体**按 13/15 比例
  跟随正文字号（默认 15 → 13，100% 上逐字节不变）。
- **字号立即生效**：`settings_schema` 里 `font.size` / `font.line_height` 的
  `Apply` 从 `Restart` 改为 `Live`；设置页 `←→` 改完由 `apply_font_live` 重排一屏
  （同时把缩放基准重置为刚填的值、档位回 100%）。`font.family` 仍是重启项。
- **F11 全屏**：`projectdocs_platform` 新增 `window_placement`（普通矩形 + 最大化 +
  样式位，来自 `GetWindowPlacement`）、`monitor_bounds`（**整块**显示器矩形）、
  `apply_borderless_fullscreen`（先 `SW_RESTORE`、改样式、`HWND_TOPMOST` 铺满）、
  `restore_window_placement`（解除置顶、写回样式、放回普通矩形、原来最大化再
  `SW_MAXIMIZE`）。全屏收起菜单 / 工具栏、保留标题行与状态栏；标题行不再是拖动区、
  四周无可缩放边缘；最大化按钮在全屏下 = 退出全屏；`quit_now` 先退全屏再记窗口几何
  （避免把显示器矩形写进 `window.txt`）；`WM_DPICHANGED` 在全屏下按当前显示器重铺。
- **Ctrl+Shift+F11 专注模式**：隐藏菜单 / 工具栏 / 状态栏 / 左侧栏 / 标签栏，只留
  正文（标题行与预览保留）；绘制侧把左侧栏从这一帧的输入里摘掉、清空命中几何，
  左侧栏的读键判据（`tree_sidebar_open` / `results_open` / `outline_open` /
  `findall_open` / `sidebar_navigation_available`）一并让位；不改写任何用户设置。
  `Esc` 在**所有面板之后**退出专注，再退全屏。
- **入口同源**：`Command::ToggleFullscreen` / `ToggleFocus` / `ZoomIn` / `ZoomOut` /
  `ZoomReset` 进命令表（可见性恒真、勾选态读 `viewmode`），菜单「查看」加 5 项，
  命令面板与快捷键走同一个 `ScrollOp`；`CommandContext` 新增 `fullscreen` /
  `focus_mode`。
- **验收**：新增 15 条单测（zoom 7 / viewmode 8）、5 条 app 级测试（缩放写回与度量、
  两端撞界可见、写失败可见、命令面板与设置页同源、专注藏状态栏不改设置、无窗口全屏
  失败干净）、2 条设置层测试（`font.size` / `line_height` 立即生效）、2 条
  `settings_store` 测试（`set_many` 单次原子写、全有或全无）、4 条像素断言
  （80%/200% 的字形墨迹 / 行高 / 行号槽 / 列数、缩放下的预览 + minimap 几何同源、
  专注模式 chrome 只剩标题行且无状态栏、全屏保留状态栏）。
- **边界（如实列出）**：缩放档位固定 80%–200%（不连续缩放到任意百分比）；重启后
  视觉字号保持但百分比回到 100%；专注模式藏起状态栏时缩放百分比提示不可见；
  全屏 / 专注不进会话；不跨显示器记忆全屏（按当前窗口所在显示器铺满）；
  预览的**字号**不跟随缩放（它有自己的排版常量；跟随的是行距与面板几何，
  缩放后随 `refresh_after_resize` 重排）；`font.family` 仍需重启。
- **顺带修复（并发测试隔离）**：`font.size` 变成运行期可改之后，进程级
  `FONT_METRICS` / 缩放档位 / 全屏 / 专注开关在 `cargo test` 并行下会串到像素测试里
  （预览图片那条按默认行高断言像素）。测试构建改成 **thread-local**，生产构建仍是
  `Mutex` / 原子；`view::body_metrics_for` 让命中侧显式接收 `Frame::font`（像素测试
  不再读全局）。另给两条原本没拿 `real_fs_lock` 的 `RealFs` 测试补上锁。

### 新增：标签管理（ROADMAP 切片 F1 / §4.6）

- **纯逻辑层** `crates/shell/src/tabmanage.rs`（零 Win32 / 零窗口状态）：tooltip 的
  延迟状态机（`Tooltip`：600 ms、同一个标签上的重复移动**不重置**计时、离开/点击/
  开菜单立刻收起）、提示文本与截断（`tip_text` / `sane_line`：控制字符换空格、
  超过 180 字符保留 `…尾部`、无标题显示「未命名 N」）、提示框几何（`tip_rect`：
  贴在标签下缘、左右夹进客户区）、批量关闭的计划（`close_plan` / `dirty_targets` /
  `batch_order` 降序 / `landing_after_close`）、重开栈（`Reopen`：LIFO、上界 20、
  空路径不收）、置顶的宽度与顺序（`slot_width` / `pinned_first` / `pin_destination` /
  `pin_mark_rect` / `title_left`）。16 条单测 + 模块文档的「红法」表。
- **tooltip**：悬停标签 600 ms 后显示完整路径（或「未命名 N」）与 `已置顶 · 只读 ·
  未保存`；画在标签下方、**不参与命中测试**、在菜单之下；`AppState` 里存每个标签的
  提示文本（`refresh_tabs` 重填），窗口过程只按 600 ms 一次性定时器置标志，主线程
  `poll_tab_tip` 标成显示并重画。`WM_MOUSELEAVE` / 单击 / 拖动 / 打开菜单都收起。
- **置顶**：`Buffer::pinned` + `Documents::set_pinned`（把缓冲搬到置顶区之后，活动
  标签跟着**文件**走）/ `normalize_pins`（稳定分区；拖动跨边界会被收拢回来）。槽位
  宽度压到 `min(每格, 88 逻辑像素)`，左侧画一条 3 px 自绘竖条（`selection_bg`），
  标题与脏标记都由 `title_left` 一处让位。随会话保存可选 `pin 1` 行（只写置顶的，
  旧会话 = 未置顶）。
- **关闭其他 / 左侧 / 右侧**：`Command::CloseOtherTabs` / `CloseTabsToLeft` /
  `CloseTabsToRight`，标签右键菜单三项 + 命令面板；只作用于**活动视图**的标签表
  （`live_strip`）。有脏标签时逐个走既有的保存/放弃/取消确认（`ScopedClose`：
  **问完才关**，任何一步取消 → 一个都不关）；没有对象时禁用并在行右端画出原因。
- **重新打开**：`Ctrl+Shift+T` / 命令面板，按栈恢复路径 + 光标 + 滚动，恢复为未置顶；
  栈上界 20、**不写盘**；无标题/空路径/替换预览快照不进栈；文件不存在时消费掉并
  给出原因。
- **接线与验收**：`view::Frame` 新增 `tip: Option<&TipStrip>`、`TabStrip::pins`，
  `draw_tab_tip` 画 `menu_popup_bg` 底 + 1 px 描边 + 一行字；`tabbar::layout_with_pins`
  在没有置顶标签时与 `layout` **逐字段相同**（单视图既有行为逐字节等价，有单测）。
  新增 3 条像素断言（tooltip 浮层、置顶竖条与压缩、标签右键菜单禁用行的原因）、
  7 条 app 级接线测试（脏标签确认与取消、干净标签直接关、分屏只关本视图、置顶顺序、
  重开为未置顶、提示文本同源、活视图标签表归属）、`session` 的 pin 往返与旧会话兼容。
- **顺带修复（E3 的接线缺陷）**：`refresh_tabs` 原来**无条件**把 A 视图的标签表写进
  `AppState::tabs`，而绘制按 `sp.live` 排版、命中按 `sp.live` 翻下标 —— 焦点在 B 时，
  活视图那一块画的是 A 的标签，点它却按 B 的下标翻文档。现在两份内容跟着 `sp.live`
  交换（`the_live_tab_strip_belongs_to_the_focused_view` 钉住；F1 的提示文本表与置顶
  标记同源，于是「画出来的 / 提示的 / 点到的」指向同一个视图）。
- **边界（如实列出）**：标签右键菜单只在 `--chrome=modern`（classic 走命令面板）；
  置顶的宽度压缩只在 classic 正文区那条标签栏上生效（标题行槽位仍等宽，但标记照画）；
  单文档在标题行画「活动标题单元」时没有 tooltip；重开栈不跨会话；批量关闭没有
  「保存全部」按钮。

### 新增：双视图 + 同步滚动（ROADMAP 切片 E3）

- **纯逻辑层** `crates/shell/src/split.rs`（零 Win32 / 零 IO）：分栏几何
  （`allocate` / `clamp_ratio` / `ratio_for_pointer` / `Layout::hit`）、标签归属
  （`Panes`：B 显式表 + A 是补集，克隆条目不从 A 移除）、跨视图拖动状态机
  （`TabDrag`：阈值 / 落点 / `Esc` 取消都只在「松开在对方视图」时改归属）、
  同步滚动的比例映射（`sync_vertical` / `sync_horizontal` / `SyncScroll::plan`）。
  27 条单测把不变量 S1–S7 与「红法」写成断言。
- **两块视图共用一套绘制代码**：`view::Frame` 新增 `body_window`（把标签栏 + 正文 +
  右栏整条限制在一个视图矩形里）、`divider`（分栏线）与 `pane`（诊断）；
  `draw_frame` 的 `left` / `editor_right` / 正文下缘 / 正文顶全部从 `body_window`
  派生，右栏宽度继续走 `minimap::gutter`。`None` 时每一个数值都与分屏之前相同
  （既有 1600+ 条测试与 58 条像素断言继续测那条路径）。`app::paint` 分屏时调两次
  `draw_frame`：活视图一次（带窗口 chrome / 状态栏 / 分栏线），非活视图一次
  （只画它那一块的标签栏 + 正文 + 滚动条）。
- **接线**：`WindowRun::split: Option<SplitState>`（方向 / 千分比 / 活视图 / 两块缓存 /
  标签归属 / 同步开关 / 拖动状态）。切视图 = 两份状态的一次**交换**
  （`TextView` 用 `mem::swap`，因为排版状态不实现 `Clone`）：活视图的滚动 / 行 / 颜色 /
  排版状态进缓存，目标视图的那一份进 `AppState` 与 `Document`。`WM_SIZE` /
  `refresh_after_resize` / 拖动分栏线都会重排两块的一屏（`page_rows` 与列数按视图算，
  所以 `PageDown` 不再按整窗翻页）。
- **键盘与鼠标**：`Ctrl+\`（左右）/ `Ctrl+Shift+\`（上下）开关分屏、`F6` 换焦点
  （单视图时仍是「侧栏 → 主题」那两级）、`Ctrl+Alt+S` 开关同步滚动；点在非活视图的
  标签栏 / 正文会把焦点先换过去（滚动条 / minimap 那几列只换焦点，避免用上一帧的几何
  误判）；跨视图拖标签在松手时改归属并激活被拖的文档。
- **同步滚动**只写**非活视图**的缓存，跟随方不回写 `apply_scroll`（反馈环在结构上
  不存在）；打开开关的那一瞬间先对齐一次；滚轮 / Page / `Ctrl+G` / 大纲点击 / refollow
  都汇到 `apply_scroll` 同一条路径。
- **边界（如实列出）**：第二视图不画 minimap；折叠只对活动视图生效；预览与顶部通道
  （输入条 / 搜索条 / 快速打开）/ 设置页 / 关窗对话框只出现在活动视图；`Ctrl+1…9` 仍按
  全局打开顺序；**分屏不进会话**；克隆视图与原件共享同一个 `Document` 与光标。

### 新增：多根文件树（ROADMAP 切片 E1）

- **E1 工作区模型**：`crates/shell/src/workspace.rs` 从「一个根」扩成 `Workspace { roots: Vec<Root> }`
  （`Root` 有稳定 `id` / 路径 / 显示名）。`roots[0]` 是**主根**：最近文件键、会话文件名、
  命名会话切换判据、`workspace.root()` 都仍以它为准，于是单根窗口的行为逐字节不变。
  新增 `add_root` / `from_saved_roots` / `same_roots` / `contains` / `root_for`；上限
  `MAX_ROOTS = 16`，重复目录与「新根在已有根内 / 包含已有根」都**拒绝并给出原因**。
  根 id 是路径小写后的 FNV-1a 64（与会话哈希同源），重建列表不会漂移；显示名单根 =
  完整路径，多根 = 目录名（重名退回完整路径）。边界是「任一根前缀」而不是「任一祖先」，
  且任何带 `..` 的未规范化路径一律算界外（只读策略不因多根放宽）。
- **树**：`filetree::Tree` 改成一列顶层根 + 一池子节点（单根节点号仍是 `0` / `idx + 1`，
  多根是 `0..N` / `N + idx`）。`with_roots` / `add_root` / `add_root_unopened` /
  `reload_root` / `toggle_root_at` / `root_count` / `root_path` 各自可单测；打开 N 个根
  只读 N 次目录，`add_root_unopened` **零读**（会话恢复专用）。每个根独立展开 / 错误：
  根读失败时那一行显示 `（不可读）` 并在状态栏给出路径，别的根不受影响。`rows()` 的
  全局 `max` 跨根生效。
- **监听**：`WindowRun.tree_watch` 从 `Option<TreeWatch>` 变成 `Vec<TreeWatch>`，顺序 =
  根顺序。`sync_tree_watch` 按根**保留已有监听**、只为新根启动；`poll_tree_events` 识别
  「根列表变了」并按根下标只 `reload_root(i)`，溢出才全量重读；单根仍是 1 个监听，
  关闭侧栏会停掉全部。
- **快速打开**：`quickopen::Catalog` 支持 `with_roots(Vec<PathBuf>)`，每条目只多一个
  `u16` 根下标；多根时按 `(根序, 路径)` 稳定排序、**重叠根按绝对路径去重**、所有根共用
  一个 `MAX_ENTRIES` 预算；单根不分配 `root_of` 表（内存与顺序与旧版相同）。候选显示
  自己根下的绝对路径，输入条标 `· 合并 N 个根`；后台扫描线程拿的是根列表，不碰启动路径。
- **项目搜索**：`results::List` 支持 `start_roots` / `roots()` / `root_of` /
  `display_file()`（多根行 `根名/相对路径`）；`run_with_options` 逐根扫描，共用文件预算与
  `MAX_MATCHES`，每批按 `(根, 相对路径)` 去重，命中按发现顺序保留根归属。应用层
  `ResultsState` 记录 `roots` / `scope` / `scope_label`：默认**全部根**，`Ctrl+Shift+E`
  （项目条或结果列表里）或命令面板「项目搜索：切换范围」按
  「全部根 → 根 1 → … → 根 N → 全部根」循环并用当前查询重跑；状态栏常驻
  `[范围：…]`，结果标题与输入条同步标注。单根不显示任何范围字样。
- **会话**：`Session.roots: Vec<PathBuf>`（空 = 旧版单根），`text()` 只在多根时于
  `workspace` 行后写 `root <路径>`，`parse` 校验数量 / 首根 = 工作区。恢复时
  `apply_session_roots` 跳过缺失根并在状态栏报数量，额外根以**未展开**状态加入（零目录
  读取）；主根不变时不重建树。单根会话文本与旧版逐字节相同；**旧版本读到多根会话会整份
  拒绝**（回默认，不损坏文档），策略写进 `session` 模块文档。
- **只读边界与入口**：`app` 里两处 `starts_with(workspace.root())` 改为
  `workspace.contains()`（`pdc://` / Markdown 外链 / 图片 / 拖放的拒绝逻辑不变）。
  命令面板新增「添加工作区根…」（`Command::AddWorkspaceRoot`，不进菜单；菜单 14 项上限
  未动）；`打开工作区…` 仍换回单根。多根 + 「全部根」范围下按 `Alt+Enter` 做跨文件替换
  会**明确提示先选根**，不会悄悄只改主根。
- **验收**：新增模型测试 14、树测试 6、快速打开测试 4、结果列表测试 3、会话测试 3、
  应用层测试 3（`adding_a_second_root_keeps_the_primary_and_merges_the_navigation_indexes`、
  `project_search_scope_can_be_one_root_or_all_roots`、
  `a_multi_root_workspace_saves_and_restores_its_root_list`）+ 文档一致性测试 1。
  单根回归由既有测试守住：首帧零目录读取 / 零清单构建、树行与节点号、结果行格式
  （`a_single_root_list_keeps_the_old_row_format`）、单根清单无归属表
  （`a_single_root_catalog_still_has_no_attribution_table`）、单根会话不写 `root` 行。
  **红法**：旧代码上 `Workspace::add_root` 与 `Tree::with_roots` 不存在（编译红）；把
  `poll_tree_events` 改回「一个根变了就重读全部根」会让
  `reloading_one_root_leaves_the_other_root_and_its_error_state_alone` 红；把多根排序
  去掉会让 `merging_two_roots_keeps_every_file_with_its_own_root` 红；把
  `results::publish_at` 的根放进去重键会让两个根的同名相对路径丢一条；把会话 `root`
  行去掉会让 `a_multi_root_session_round_trips_the_root_list` 红；把 `contains` 换回
  主根 `starts_with` 会让 `the_boundary_is_any_root_prefix_not_any_ancestor` 红。
- **边界（明确未做）**：跨文件替换（切片 B）一次只作用于一个根；Find All 的组头仍显示
  相对路径（多根下可能出现同名组头，导航各自正确）；最近文件、自动会话文件名、命名会话
  的跨根判据都以主根为准；没有「移除根 / 调整根顺序」的命令（重开工作区或下次会话恢复
  时按保存的列表来）。

### 新增：命名会话（ROADMAP 切片 E2）

- **E2 命名会话**：新增纯逻辑模块 `crates/shell/src/named_session.rs`（零 Win32、零
  `WindowRun`）：`save` / `load` / `list` / `import` / `export` / `write_export`，文件落在
  `%LOCALAPPDATA%\ProjectDocs\sessions\named\<名字>.txt`，与自动会话（`sessions\<工作区
  哈希>.txt` + `last.txt`）**物理隔离**。格式就是 `session::text` 的 v2 文本（不是 JSON）；
  导出 / 导入搬运原始字节，复制或另存为的副本可以再导入，逐字兼容。
- **名字安全**：最多 64 字符；拒绝 `< > : " / \ | ? *`、控制字符、`.` / `..`、以点结尾
  与 `CON` / `NUL` / `COM1` / `LPT9` 等保留名；首尾空白去掉。**重名默认拒绝**（输入条
  显示原因），保存时**再按一次 `Enter`** 才覆盖；导入不自动覆盖。
- **列表与入口**：菜单「文件」与命令面板共用 `Command::SaveNamedSession` /
  `OpenNamedSession` 两条命令（同一条 `ScrollOp` 路径）；列表复用命令面板浮层（可输入
  过滤，`↑↓` 选择、`Enter` 加载、`Esc` 关闭）。`ScrollOp::NamedSessionExport` /
  `NamedSessionImport` 走系统文件对话框（命令面板提供；不进菜单 —— 菜单项上限 14 由
  `menu::tests::the_longest_menu_is_short_enough_to_fit_without_scrolling` 守着）。
- **加载语义**：`load_named_session` 复用 `apply_session_to_window`（自动恢复与命名会话
  同一套「打开标签 + 光标/滚动/折叠/书签 + 活动项 + 侧栏」代码），命名会话额外要求
  **精确对齐**三个侧栏开关与 minimap；会话标签按保存顺序前移到最前面，**不关闭**窗口里
  已有标签；跨根加载按一次显式「打开工作区」切换。缺文件 / 损坏 / 根不存在 / 旧格式
  无根 / 超限都在输入条与状态栏给出原因，失败不改窗口、不产生脏状态。
- **上界**：命名会话最多 **50** 个；单个文件 **1 MiB**；标签数沿用 `session::MAX_TABS` =
  20（窗口侧截断时状态栏写明「共 N / 前 20」；读取 / 导入超过 20 个标签直接拒绝）。
  撞界拒绝而不是静默截断。
- **验收**：新增纯逻辑测试 9 条（`named_session/tests.rs`）+ 应用层测试 5 条
  （`app.rs`：保存→列表→加载的顺序/活动项/光标/滚动/折叠/flags、失败可见且窗口不变、
  只读工作区不脏、自动会话与命名会话互不覆盖、输入条二次 Enter 覆盖）+ 像素断言 2 条
  （命名列表浮层、文件菜单两条会话命令及其禁用原因）+ 文档一致性测试 1 条
  （`conformance::docs`）。**红法**：旧代码上 `named_session.rs` 不存在，文档测试直接
  读不到文件；实现后把 `apply_session_to_window` 的 `positions` / `folds` 应用删掉会红；
  去掉 `validate_name` 的 `/` `\` 检查会红；导入先写后校验会红；命名会话写进
  `sessions\last.txt` 会红。

### 新增：编辑器右栏（ROADMAP 切片 H：滚动条收口 + minimap）

- **H1 右栏几何只有一个来源**：新增纯逻辑模块 `crates/shell/src/minimap.rs`。`minimap::gutter`
  从「预览左缘（预览关着 = 客户区右缘）」扣出 `[minimap][垂直滚动条]`，给出
  `editor_right` / `text_right` / 两个矩形；`view::draw_frame` 的正文列数、滚动条轨道、
  水平条范围与像素断言全部读它。`FrameStats` 新增 `editor_right` / `text_right` /
  `minimap_rect` / `minimap_viewport`。minimap 关着时 `text_right == editor_right` ——
  与切片 H 之前**逐字节等价**。
- **H2 滚动条收口**：垂直条落在 `[editor_right - scrollbar.width, editor_right)`，
  水平条落在 `[left_edge, editor_right)`；预览开着时两条都在预览左侧，**不覆盖预览任何
  像素**；侧栏底部不再被水平条压住。命中顺序改为「chrome → 预览 → minimap → 滚动条」，
  命中矩形仍只取上一帧 `FrameStats`。`wrap` 开时水平条不画（`scroll_columns_for` 纯函数）。
- **H3 可开关的 minimap**：设置项 `minimap`（开关，缺省 `true`）与 `minimap.width`
  （60–160，缺省 90）进 `settings_schema` 与设置页（「文件树 / 大纲 / 预览」分类），
  从 `planned` 改为可改。菜单栏「查看」、命令面板、设置页、`Ctrl+Alt+M` 四处同源；
  改完立即重排 + 原子写回；会话恢复按工作区记住开关（默认开不写行，旧版本逐字节兼容）。
- **H4 有界渲染**：桶数 = 右栏高度 / 3（≤ 512）；行 → 桶只用 `total_lines`；每桶只读一行
  开头 256 B，重建上界 **≤ 64 KiB / ≤ 512 次采样**。`Document` 新增 `revision()` /
  `instance()`（提交编辑 / 撤销 / 重做 / 放弃事务时 +1），密度层按它缓存：**滚动 N 次
  重建 0 次**，只有打开 / 编辑 / 重载 / 改尺寸才重建。超界按已有桶保守外推并标注。
- **H5 交互**：视口框表示当前一屏；点击 / 拖动走 `scrollbar::line_at_y` 同一反向映射；
  minimap 上滚滚轮滚动正文；`minimap_drag` 与 `scrollbar_drag` / `hscrollbar_drag`
  互斥，鼠标抬起统一清空；拖动越界不改变归属。拖动不改变光标 / 选区 / 折叠 / 书签。
- **H6 降级与边界**：正文区窄于 `minimap.width × 3` 时不画并在状态栏说明；超长行占比
  超过 1/4 退化为比例条；采样预算不足按已有桶外推；折叠区画淡带；软换行不改变桶映射；
  纯预览页（G3）没有右栏；首版不接语法高亮、不做全文密度图。
- **UI 验收**：新增内存 DIB 像素断言 4 条（预览关 / 预览开 / 侧栏开三组几何 + 轨道右缘、
  minimap 关掉时列数恢复、桶与视口框像素、200% DPI 右栏宽度），以及应用层命中 / 设置 /
  会话 / 密度层重建计数断言。**红法**：把滚动条起点改回整窗 → 预览右缘断言红；去掉
  `Cache::fresh_for` 的版本判断 → 「滚动 20 次重建 0 次」红；把 `text_right` 改成
  `editor_right` → minimap 像素被正文盖住、列数断言红。
- **基准**：`minimap_1gib_scroll_bench`（默认 `#[ignore]`）在 1 GiB 上量密度层构建
  耗时 / 读量 / 采样次数与 100 帧的 p50 / p99；断言密度层只构建 1 次、每帧读量与
  文件大小无关。**本机实测（release）**：密度层构建 **4,661 µs**、读 **51,200 B**、
  采样 **200** 次；滚动 100 帧 **minimap 关 p50 133 µs / p99 227 µs，开 p50 133 µs /
  p99 227 µs**，每帧读 **131,072 B**（与关着时相同）。复跑命令见模块文档。

### 新增：编辑顺手（ROADMAP 切片 D：右键菜单 / 行操作 / 自动缩进 / 编码转换）

- **D1 正文右键菜单**：在正文上按右键弹出九项（剪切 / 复制 / 粘贴 / 全选 / 转到行 /
  查找 / 替换 / 复制完整路径 / 打开所在文件夹）+ 三条行操作。判据抽成纯函数
  `app::body_context_hit`（正文矩形内才弹；标题行 / 菜单栏 / 工具栏 / 状态栏 / 侧栏上不弹），
  行由 `menu::body_context_rows` 从**命令表**生成，所以「菜单里有什么」与「快捷键做什么」
  同源。**禁用项把原因画在行的右端**（`menu::right_text` → `view::draw_popup`），
  同时照旧进状态栏；点菜单外面或 `Esc` 关闭；`--chrome=classic` 下没有自绘弹出层，
  右键不动任何状态（与标签右键菜单同一条边界）。
- **D2 行操作最小集**：新增纯逻辑模块 `crates/shell/src/lineops.rs`（零 Win32 / 零
  `Document`）：复制 / 删除 / 上下移动 / 排序 / 去重 / trim / 大小写 / 注释切换。几何
  （块 + 两侧邻居 + 光标）由 `Editor::line_op` 一次读出，`lineops::plan` 算成**一个**
  `(start, end, bytes)`，`Editor` 只做一次 `doc.replace` + 一次 `end_edit` ——
  「每命令一个撤销单元」是靠**形状**保证的。键位：复制 `Shift+Alt+↑/↓`、删除
  `Ctrl+Shift+K`、上移/下移 `Alt+↑/↓`（原 `Alt+↑/↓` 的实现合并进同一条路径）、
  切换注释 `Ctrl+/`（带 `Alt` 时不触发 —— AltGr 键盘上 `/` 会带 `Ctrl+Alt`）；排序 / 去重 / trim / 大小写只在命令面板（九条全塞进「编辑」菜单会
  让弹出层高过最小窗口，`menu::tests::the_longest_menu_is_short_enough_to_fit` 守着）。
  注释前缀按语言（`lineops::comment_prefix`），没有行注释的语言**禁用并说明原因**。
- **D3 `Enter` 自动缩进**：新增纯逻辑模块 `crates/shell/src/autoindent.rs`。复制光标
  所在行的行首空白；光标前最后一个非空白字节是 `{` / `(` / `[` 时加一级；光标后紧跟**配对**
  闭括号时再补一个换行 + 基缩进（闭括号回退）。级别按 `indent.style` / `indent.width`
  决定 Tab 还是空格；行首空白最多复制 256 字节。插入仍走 `Editor::newline`（一个事务，
  多光标各按自己的行算）。**粘贴 / 输入法上屏 / 软换行 / 折叠都不经过它**。
- **D4 编码转换与重新解释**：新增纯逻辑模块 `crates/shell/src/encoding_ops.rs`
  （状态机 + 预览文案 + `reinterpret_conformance`）。命令面板八条：`转换为 UTF-8 /
  UTF-8 BOM / UTF-16 LE / UTF-16 BE`、`重新解释为 UTF-8 / GB18030 / Latin-1 / UTF-16 LE`。
  **第一次只给预览、再执行一次才确认**（`WindowRun::encoding_pending`，任何别的动作都会
  清掉它 —— 与 `reload_confirm` 同一条纪律）。转换复用 E16 的写路径（分块转码 + 全量重写 +
  原子替换），重新解释走 `open_file_indexed_as`（只换解码器、不写盘，状态栏编码/换行/语言
  一起重算）。保护：只读不能转换、脏文档不能重新解释、无标题 / 非 Unicode 目标 / 超
  `convert_limit_mb` 一律拒绝并给原因。
- **只读保护**：`CommandContext` 新增 `readonly` / `comment` / `has_path` 三个事实；
  只读文档下剪切、粘贴与全部行操作**禁用**，`disabled_reason` 给出同一句可操作的原因
  （「只读文档：先解锁编辑（--edit 或 文件 > 允许编辑）」）。
- **UI 验收**：新增内存 DIB 像素断言 `body_context_popup_paints_background_reasons_and_an_empty_check_column`
  （弹出层底色 / 禁用项原因墨迹 / 勾选列为空）。
- **测试**：`lineops` 13 条、`autoindent` 9 条、`encoding_ops` 11 条、`menu` 3 条、`editor`
  11 条、`app` 6 条、`commands` 交叉断言 + 像素 1 条。**红法**：删掉 `facts.readonly`
  一条会让 `readonly_documents_can_never_be_converted` 变红；`begin` 直接返回 `Apply`
  会让 `convert_always_asks_first` 变红；去掉 `lineops::finish` 的「逐字节相同 →
  `Unchanged`」会让「已经排好序再排一次」压出一个撤销单元；把 `Editor::line_op` 改成
  两次 `replace` 会让 `every_line_op_is_exactly_one_undo_unit` 变红。
- **键位让位（请留意）**：`Shift+Alt+↑/↓` 从「扩选」改为「复制行」（扩选仍然有
  `Shift+↑/↓`）；`Ctrl+/` 新增为「切换行注释」。两者都是**有意**的占用，若要保留旧的
  扩选语义，删掉 `key_ops` 里那一个分支并把 `LineDuplicate` 的 `key` 置空即可。
- **审查修正（切片 D，lead 2026-12-02）**：右键不再复用左键语义（**保留选区** —— 否则右键菜单
  的 Cut/Copy 永远灰着；且不折展、不在覆盖层上触发左键动作）；`Enter` 恢复「替换选区」；
  `Dedupe` 改 `HashSet`（O(n)）并给行操作加 **20 万行**上界；`ToggleComment` 的字母数字
  前缀要求词边界（`REMOVE` 不再被当成 `REM` 注释）且纯空白行不注释；
  「复制完整路径」与「转换为…」在无路径 / 只读时正确禁用并给原因。
- **如实边界**：多光标的行操作合并成一个块；行操作后选区收拢；一次行操作最多 8 MiB；
  自动缩进不做词法分析、不按 `:` 缩进；转换只支持 Unicode 目标；D5（自动闭合括号 /
  Column Editor / 虚拟空间）**未实现**。

### 新增：代码阅读（ROADMAP 切片 C：语言折叠 / 符号大纲 / 坐标合成）

- **C1 语言折叠**：新增纯逻辑模块 `crates/shell/src/codefold.rs`（零 Win32 / 零 HWND /
  零 `Document`）。三种规则：`{}`（Rust / C / C++ / Go / Java / JS / TS / C# / PHP 及其它
  C 系）、`begin-end`（Ruby / Lua / Ada）、缩进（Python 与没有专用规则的语言按缩进
  近似；Python 要求上一行以 `:` 结尾，续行参数不折）。可折区间交给 `fold::Folds::rebuild_units`
  —— 与 Markdown 标题折叠共用同一张「显示行 ⇄ 缓冲行」映射，所以软换行、光标、选区、
  命中、滚动、refollow 仍走同一张可见段表（C3）。
- **键位与 fold margin**：`Shift+Alt+1` 折到一级、`Shift+Alt+9` 折全部、`Shift+Alt+0`
  全展、`Ctrl+Shift+[` / `]` 折 / 展光标所在当前层。正文行号槽右缘（行号与正文之间）的 10 px 画 `+` / `-`，
  单击折/展（命中与绘制共用 `view::FOLD_MARGIN_WIDTH` 与 `view::fold_margin_width`）。
  侧栏标题在非 Top 10 语言上标实际近似方式。
- **C2 符号大纲**：新增纯逻辑模块 `crates/shell/src/symbols.rs`。`Ctrl+Shift+O` 对代码
  文件显示函数 / 方法 / 类 / 结构 / 接口 / trait / 模块 / 常量；复用现有左侧栏、键盘导航、
  三角折叠与点击跳转（`Symbol::line` 是真实定义行，1 基）。判据是行首声明 + 注释/字符串
  排除；调用 / 控制流 / 原型不算，一行最多一个。Markdown 仍是标题树；`@符号` 仍是快速
  打开里的跨文件模糊入口。未覆盖语言用通用声明表，标题标实际近似方式。
- **有界**：语言折叠 1 MiB 样本 / 4096 区间 / 单行 4 KiB；符号 2000 个 / 1 MiB / 4 KiB。
  撞界 `truncated`，侧栏标题标「已截断」；不完整样本里未闭合的折叠区间直接丢弃。
- **会话与安全重建**：折叠头按**行号**进既有 v2 会话；重新打开面板按行号恢复。编辑 /
  重载后从内存重解析，折叠单元表变化时清空位图（不把旧的第 N 位套到新块上）。
- **验收**：新增 27 条 `codefold` 单测、17 条 `symbols` 单测、6 条 `fold` 通用单元测试、
  8 条 app 断言（折叠不改字节/撤销/全文读取、被折叠目标提示、fold margin 点击、符号
  跳真实行、符号截断、会话恢复与结构变化重建、代码折叠 × 软换行同一张表、当前层折叠）
  与 2 条内存 DIB 像素断言（fold margin、符号大纲行）。**红法**：非 Markdown 打开面板在
  旧代码上直接返回、fold margin 循环在旧绘制路径不存在、注释/字符串排除删除会让
  `braces_in_comments_and_strings_do_not_fold` / `comments_and_strings_do_not_produce_symbols`
  变红。
- **如实边界**：折叠数据与符号面板同一次有界读取（按 `Ctrl+Shift+O` 才有，关面板即全展）；
  fold margin 依赖行号槽；缩进回退可能把多行参数折成块；符号解析不是 LSP / tree-sitter，
  不区分作用域、不展开宏。**折叠只影响视图：任何「折叠后保存少了内容」都是 bug。**
- **审查修正（lead 2026-12-02）**：`begin-end` 开块词只认行首（`do` / `function` 允许
  行中），Ruby 修饰 `if/unless/while/for/case` 不再开假块，Ada 的 `begin` 不再开块；
  JS/TS 反引号模板串、Java `"""`、C# `@"…"`、Go 反引号支持跨行；未覆盖语言标题按实际
  规则标「花括号近似 / begin-end 近似 / 缩进回退」；恰好 4096 区间 / 2000 符号不再误标
  「已截断」；fold margin 双击只 toggle 一次；面板关闭时 `outline_dirty` 不触发解析。
  **明确不覆盖** PHP heredoc / Rust 原始字符串 / JS 正则字面量里的括号。

### 新增：跨文件替换（ROADMAP 切片 B：清单 / 预览 / 应用 / 失败清单）

- **B1 清单**：项目搜索条里 `Ctrl+H` 打开「替换为」。`Alt+Enter` 扫描工作区并给出
  「将修改 N 个文件 / M 处」；复用项目搜索的 `.gitignore`、包含 / 排除、大小写 / 全词 /
  正则。扫描与预览**只读**：`ws_replace::scan` 不调用写盘路径（单测用可计数写入探针 +
  真实临时目录的 mtime/内容断言钉住）。
- **B2 预览**：清单 + 每个文件的真统一 diff（复用 `Hunk` / `DiffLine`）写成只读 `*.diff`
  标签页；快照落在 `%LOCALAPPDATA%\ProjectDocs\preview\`（`PDC_PREVIEW_DIR` 可覆盖，测试用），
  工作区不变。确认前不写任何工作区文件：没有 `Preview` 状态时 `Ctrl+Enter` 只提示。
- **B3 应用**：`Ctrl+Enter` 逐文件写入；每个文件写前重新核对长度 / mtime / 文件身份，
  重算命中数与输出哈希并与预览比对；写盘走「临时文件 + `FlushFileBuffers` +
  `ReplaceFileW`」（新增 `save_convert::write_bytes_atomic`，复用分层保存的全量重写档）。
  只读、二进制、编辑器里**有未保存改动**、单文件超 4 MiB、编码往返不一致都跳过并写明原因。
  后台线程可 `Esc` 取消；取消后已写文件保持完整、未写文件原样。
- **B4 失败清单**：状态栏「已改 N 个文件 / M 处（逐文件原子替换；跨文件不可整体撤销）」；
  有失败或取消时另开只读报告标签，列成功 / 失败（原因）/ 未尝试，并明说
  「目标保持原样：不存在写了一半的文件」。**不宣称跨文件事务**。
- **编码 / EOL**：按文件各自解码（UTF-8 / UTF-8 BOM / 带 BOM UTF-16 LE/BE / GB18030 /
  Latin-1）再编码回同一种编码，写前做「原样往返」校验；EOL 不归一化。无 BOM 短 UTF-16
  按既有判据视为二进制并跳过（不猜）。
- **上界**：单文件 4 MiB、扫描 2000 文件 / 64 MiB、清单 100 文件 / 10000 处 / 16 MiB、
  跳过清单逐条 50 条；撞界只保留已确认部分并标「已截断」，不拿半份文件重写。
- **代码**：新增纯逻辑模块 `crates/shell/src/ws_replace.rs`（零 Win32 / 零 HWND /
  零 `Document`）+ 23 条单测；`crates/core/src/search.rs` 新增
  `find_hits_in_bytes` / `replace_in_bytes`（与编辑器替换共用 `expand_in_hay`）。
  `app.rs` 只接线（`WsPlanJob` / `WsApplyJob` / 状态机 / 项目条字段）；新增 10 条 app 断言
  （预览不写工作区、确认后写、Esc 取消、脏缓冲不覆盖、旧预览被拒绝、键位回退、
  过滤变化拒绝、线程起不来报失败、会话过滤等）与 1 条内存 DIB 像素断言（替换字段 + 结果页脚）。

### 新增：搜索闭环（ROADMAP 切片 A：Find All / Mark All / 书签 / 搜索历史）

- **Find All**（`Ctrl+Alt+F`）：当前文档 / 所有打开文档 / 当前工作区三种范围（面板里 `Tab` 循环）；
  按文件分组（组头带 `[未保存]` / `[外部已修改]` / `[无标题]` 来源）、组内按行号与命中片段列出；
  结果虚拟化（`findall::ROWS_BUILT` 钉住 5000 行只格式化一屏 30 行）；`Enter` / 单击 / `F4` / `Shift+F4` 跳转；
  `Esc` 取消扫描并关闭。当前文档与打开文档复用 `SearchJob` 流式发布（新增 `SearchJob::hits_since` 只取增量），
  工作区复用 `scan_files` 与 `.gitignore`。上界 = `min(search.max_hits, 50000)`，撞界显示「已截断」。
- **Mark All**（Find All 里 `Alt+M`）：当前文档命中画成临时下划线（`marks::MAX_RANGES = 10000`），再按清除；
  新搜索前、关闭面板与编辑正文时清空。只读文档可标记且不产生脏状态。
- **行级书签**：`Ctrl+F2` 切换、`F2` / `Shift+F2` 上/下一处、`Ctrl+Shift+F2` 清空；存行首字节偏移并随编辑平移
  （`bookmark::Set::after_edit`），折叠/软换行不改变缓冲行；行号槽右缘画短竖条；按会话保存
  `bookmarks` 可选行（旧会话读成空），**重载即清空**，索引就绪后按行号恢复，每文档最多 512 条。
- **搜索历史**：查找 / 替换各 20 条；`Alt+↓` 展开下拉（`↑↓` 选择、`Enter` 采纳、`Esc` 收起），
  Enter/F3 接受搜索时记录。文件 `%LOCALAPPDATA%\ProjectDocs\search-history.txt`，≤ 64 KiB、
  临时文件 + 原子替换；缺失 / 版本不认识按空历史，坏行跳过。
- 新增内存 DIB 像素断言：Find All 组头底色、Mark All 下划线与书签槽、历史下拉底色与文字。
- 新增 app 断言：1.4 MB / 20 万处命中在扫描结束前就出现首结果、关闭取消 < 200 ms；书签在只读与编辑后的平移；
  Find All 落点在软换行 + 水平滚动下仍是缓冲区 `[4, 10)`；只读文档 Mark All 不 dirty。

### 修复：桌面启动、文件关联与侧栏坐标

- 无参数交互式启动不再被默认只读模式误判成脚本调用，双击图标会打开空白文档；重定向、JSON 与启动计时调用仍按原契约退出。
- 安装器为常见文本/代码扩展名注册当前用户默认关联、打开方式与默认应用能力表；覆盖安装保留原始关联备份，卸载只恢复仍由 ProjectDocs 持有的关联，不覆盖用户后续修改。
- 文件树、大纲和结果侧栏打开时，正文点击、主/多光标、括号下划线与输入法定位共用同一个正文原点，消除固定的侧栏宽度偏差。新增真实点击字节偏移与内存像素回归。

> ### 修复：发行候选的端到端验收与真实窗口回归（C24 / RD-11）
>
> 在最终安装包的隔离工作区中验收安装、覆盖升级、`editor .`、快速打开、项目搜索、
> 行列定位与括号、大纲折叠与跳转、本地链接/锚点/PNG 图片、AI 外部更新、会话恢复和卸载。
> 修复预览首次获得焦点时 Enter 不打开首个链接、会话恢复后光标/选区/括号像素未同步、
> 菜单首次松开误关闭及第二次点击松开重新打开的问题。TSF 快捷键/导航键不再先交给输入法，
> `VK_PROCESSKEY` 仅在扫描码明确且非文本合成期间还原。`--json` 与 `--startuptime` 的报告
> 不再于提前退出或正常关窗时重复输出。新增菜单完整点击、链接选择、IME 映射、会话像素和
> 单次诊断输出回归；最终测试数、性能与发行包校验见 `research/AI-WORKSPACE-READER-C24.json`。
> 安装包仍未做 Authenticode 签名；真实系统配置未被验收脚本改写。

> ### 新增：有界视口内的括号配对（C19 / RD-09）
>
> 光标旁的 `()[]{}` 以两条下划线标出当前配对；复用真实高亮排除字符串/注释，软换行、
> 折叠、CJK 和水平滚动共用 `caret_pixel` 坐标。只读与编辑一致，配对不随光标闪烁熄灭。
> 扫描只覆盖可见邻域：256 行、单行 64 KiB、4096 对；mismatch、折叠/屏外另一端、超长行
> 均无配对，不扫全文。`match_brackets` 从“未实现”变为默认开启、立即生效的持久设置。
> 覆盖真实高亮、嵌套、mismatch、多行、CJK、只读/软换行窗口链和内存像素测试。

> ### 新增：per-user 安装、终端与工作区入口（C18 / RD-10）
>
> 安装器新增用户 PATH 去重添加、文件夹/目录背景右键（`%V` → C04）和常见文本/代码
> 类型的 OpenWithProgids（不更改默认关联），继续提供桌面/开始菜单与卸载入口。覆盖升级
> 幂等，正在运行的实例仍先走正常关闭。卸载按安装状态只清理本安装器创建的 PATH 与注册值；
> 不再递归删除安装目录，用户另外放入的文件会保留。新增 `system.ps1` 沙箱适配和
> `test-install.ps1`：模拟系统状态下完成安装、真实子进程 `editor .`、覆盖升级、选择性卸载、
> 已有 PATH/ProgID 保留；测试不写真实系统配置或用户目录。签名与 MOTW 边界不变。

> ### 新增：按工作区恢复完整阅读会话（C17 / RD-10）
>
> 会话格式升级为版本 2：保存规范化工作区根、标签顺序、活动路径、主光标/选区、滚动段、
> 树/大纲/预览与折叠标题行。每个工作区独立文件，另有最近根指针；显式改根不会混入旧
> 工作区。保留旧 `active N + 路径` 格式兼容；标签、折叠与文件大小分别有界，损坏输入不
> 产生半截会话。写入改为同目录同步临时文件 + 原子替换，Windows 可覆盖旧文件。恢复按
> 路径定位并夹紧光标/滚动，缺失文件计数提示；折叠状态随标签切换保存。修正节点下标误用
> 标题行号导致的非首标题无法折叠问题。测试覆盖完整窗口状态、旧格式、损坏/超限输入、
> 多工作区、缺失与变短文件及覆盖写。

> ### 新增：默认安全阅读与设置持久化读回（C16 / RD-09）
>
> 工作区默认只读；`--edit` 或「文件 > 允许编辑」显式解锁，`--readonly` 始终优先。
> 当前文档与新打开标签共享权限状态，工作区外链接仍只读；正文、IME、粘贴和替换在锁定
> 状态下均不能修改文档。新增 `reader.default_read_only` 设置，并修正 `theme`、`wrap`、
> `indent.style` / `indent.width` 的启动/打开读回。环境变量优先于设置文件，CLI 的换行
> 参数优先于 `PDC_WRAP`；设置页来源、应用时机、帮助与用户文档同步。覆盖真实输入链、
> 新标签继承、偏好优先级、持久化与菜单/命令面板回归。

> ### 修复：外部截断与重写期间不再访问失效映射（C15 / RD-07）
>
> `SegmentedMap` 保留逻辑窗口与并行读取接口，但正文、搜索和索引改用文件句柄上的有界
> 位置 I/O；不再依赖 `memmap2`。读取前后核对卷/文件索引、长度和 mtime，短读或代际变化
> 返回错误，后台索引的收尾读取失败不再被吞掉，也不会把半份结果标成完整。重载先取消并
> 等待旧索引，再打开新文件。测试覆盖真实 Windows 高频截断/覆写、反复原子替换/删除/重建、
> 同长度同 mtime 替换识别，以及既有保存、搜索和外部重载回归。性能影响留给 C20–C24 测量。

> ### 新增：文件树外部事件与保状态刷新（C14 / RD-07）
>
> 树可见时使用可取消的 Win32 overlapped 目录监听，真实新建、删除、重命名和批量 AI 写入
> 都会刷新已经展开的目录；关闭树、隐藏侧栏或改根会停止旧监听。刷新保留节点身份、展开、
> 按路径选中的行和滚动位置，消失节点安全降级。通知队列上限为 1，溢出升级为全量刷新并
> 显示状态；不存在或不可读根目录异步报告错误。监听不进入首帧路径。测试覆盖真实事件、
> 满队列溢出、线程停止、改根隔离及 FakeFs/真实目录的保状态与删除边界。

> ### 新增：所有标签的外部更新与通知（C13 / RD-07）
>
> `poll_reload` 由 active-only 改为当前优先、每轮最多四个缓冲区的轮转检查。每个 Buffer
> 独立保存 Clean/Reloaded/Modified/Gone；后台干净文件安全重载，后台脏文件只标记，切标签时
> 给出对应提示。重载按下标保留光标、选区、顶行/顶段与格式，保存中的缓冲区拒绝重载。
> 真实 Windows 原子替换测试覆盖后台/活动、干净/脏、追加/等长覆写/删除、重复通知与保存保护。

> ### 新增：有界、可取消的本地图片预览（C12 / RD-08）
>
> Markdown 预览支持本地 PNG/JPEG：只在可见且预览打开时启动后台任务，滚出可取消、回来复用
> 缓存；关闭/切文档丢弃旧代际结果。使用锁定的 image 0.25.6，仅启用纯 Rust png/zune-jpeg，
> 无新增原生依赖。文件上限 16 MiB、最大边 8192、最多 16M 像素、总缓存 64 MiB；先读尺寸再
> 解码。图片等比缩放并按背景合成透明度，加载/损坏/协议/路径错误均有可见状态。覆盖真实
> PNG/JPEG、中文路径、取消/重启、缓存淘汰、失败文字与 RGBA 内存像素测试。

> ### 新增：Markdown 本地链接与锚点导航（C11 / RD-08）
>
> 预览保留链接目标并绘制链接色、下划线、选中态和真实命中矩形；鼠标点击或 Tab/Shift+Tab
> + Enter 可打开。`markdown_link` 支持相对/绝对、中文、空格、百分号解码、当前文档与
> GitHub 风格标题锚点（含重复标题）。目标在当前窗口打开，工作区外文件始终只读且根不变；
> http/https/其它协议不启动浏览器或访问网络。缺失文件、目录、控制字符、坏转义与锚点缺失
> 均有状态栏错误。覆盖真实打开/光标、键盘、协议矩阵及内存像素测试。

> ### 新增：Markdown 折叠真正隐藏正文（C10 / RD-06）
>
> `TextView::load_visible_window` 将折叠可见缓冲行排成最终稀疏 `RenderedRow`；滚动/跳转、
> 编辑跟随和重载共用该路径，无折叠时保留原连续窗口。折叠+软换行保留行号、段号和字节
> 偏移，折叠头绘制独立 `[+N]` 元数据，不改变文本或光标列。高亮按真实行号取字节，并扫描
> 隐藏注释/围栏以推进状态；测试覆盖最终行表、跨折叠回填、嵌套映射、外部原子替换重载、
> 零折叠等价，以及与纯可见文本参考帧一致的内存像素。

> ### 新增：文件树、大纲与命令面板完整键盘导航（C09 / RD-03）
>
> 文件树与大纲打开后获得导航焦点，支持上下选择、左右展开/收起、Enter 打开/跳转、
> Esc 关闭；F6 在正文与当前侧栏之间切换，无侧栏时仍切换主题。选中项自动滚入可见区，
> 大纲折叠后按标题身份保持选中，Enter 同时定位视口/光标并带动预览。修复树滚动后的
> 二次偏移和选中高亮坐标；命令面板超过 12 条时跟随选中项滚动。包含生产动作链、上层
> 面板按键优先级及 200% DPI 内存像素/命中一致性测试。

> ### 新增：项目搜索选项与路径过滤（C08 / RD-04）
>
> 项目搜索支持 Alt+C/W/E 切换大小写、全词、正则；Tab/Shift+Tab 切换查询/包含/排除。
> 新增 `path_filters`：分号分隔的相对路径 glob（`*`/`**`/`?`），在内容读取前过滤，
> 不改变 .gitignore 语义。非法模式不会启动任务，错误与截断保持可见。测试证明匹配选项
> 进入真实扫描，且被排除文件不发生内容读取。

> ### 新增：项目搜索可直接输入查询（C07 / RD-04）
>
> 无选区时不再停在“先选中”：顶部查询条直接收字符，Enter 启动，Esc 取消并关闭；
> 有单行选区时预填并立即搜索，再次 Ctrl+Shift+F 只聚焦而不丢现有结果。查询、工作区根
> 和递增代际绑定到后台任务，旧列表由旧任务独占，不写入新结果。新增输入/焦点/任务代际
> 测试与查询条像素验收。大小写/全词/正则及 include/exclude 留给 C08。

> ### 修复：多文件打开不再把选项值当成文件（C06 / RD-05）
>
> `ParsedArgs` 保存解析后的有序额外路径，主程序不再二次扫描原始 argv。
> `--tier full`、`--chrome modern`、`--wrap-columns 80` 等取值不会生成错误标签；
> 参数可位于文件前后，`--` 后的字面路径保持原样。新增参数顺序矩阵测试。

> ### 修复：`文件:行:列` 现在定位真实光标（C05 / RD-05）
>
> 新增 `app::locate_active`：复用索引滚动、视口原始偏移与 caret 的 CJK/Tab/软换行
> 换算，同时移动视口与主光标。小文件在 1 MiB 有界读取内精确查行；越界目标安全夹紧，
> 大文件不退回全文数行。JSON 新增实际 `located_column`，人读报告同时给出行列。

> ### 新增：目录与工作区打开入口（C04 / RD-01）
>
> `editor .` / `editor <目录>` 现在打开工作区；支持目录与文件混合参数、拖放目录、
> 文件菜单和命令面板的“打开工作区…”。平台层用 `IFileOpenDialog` + `FOS_PICKFOLDERS`。
> 目录欢迎页不创建临时后备文件，打开首个真实文件会替换欢迎页；改根会取消旧的
> 快速打开/项目搜索任务并重建文件树。首帧统计新增欢迎消息码元，避免把欢迎页误判为
> 绘制失败。一次指定多个目录会明确返回参数错误。

> ### 新增：窗口级统一工作区根（C03 / RD-02）
>
> 新增 `workspace::Workspace`，在首个文件父目录上建立规范化绝对根。文件树、快速打开、
> 项目搜索与最近文件统一读取 `WindowRun.workspace`，切换嵌套目录中的标签不再改变
> 搜索/导航范围。新增跨目录切换回归测试；显式目录打开与改根由 C04 接入。

> ### 文档：AI 工作区只读阅读器需求与验收基线（C02）
>
> 新增 `RD-01`～`RD-11` 与 C01–C24 的追踪表，每项绑定独立提交和真实行为验收。
> SPEC/README/用户手册明确当前目录入口、项目搜索、精确定位和外部更新边界；
> Markdown 折叠在 C10 前只能标为「部分实现」。保留历史实测，同时记录当前
> T1/T3/冷索引回退由 C20–C24 处理。清理正则、替换预览、多行缩进、路径规范化、
> 设置页等过期说明；conformance 新增需求追踪与折叠状态守卫。

> ### 测试：用户数据目录在线程内隔离
>
> 备份与最近文件的 app 级测试通过测试构建专用的线程局部目录覆盖走完整生产链路，
> 不再写、扫描或清理真实 `%LOCALAPPDATA%\\ProjectDocs`。生产目录选择逻辑不变；
> 默认环境下的 `cargo test --workspace` 不再依赖真实备份目录的权限与历史内容。

> ### 新增：回答输入法的「光标在哪」查询（`WM_IME_REQUEST`）+ 窗口成为真正的 TSF 应用
>
> **症状**：切到豆包输入法后拼音打不进正文（敲 `nihao` 什么都没有），Windows 自带的
> 微软拼音正常。
>
> #### 根因（第一次诊断是错的，这里记的是改正后的）
>
> 第一版诊断说「豆包只发了 `WM_IME_STARTCOMPOSITION` 就不动了」，并据此判定
> 「本窗口不是 TSF 应用」—— **那条结论建立在一张错的消息号表上**：
> `WM_IME_STARTCOMPOSITION` 是 **0x010D**，而 `0x0288` 是 **`WM_IME_REQUEST`**
> （输入法发问、窗口回答的消息）。日志里那一串
> 「`WM_IME_STARTCOMPOSITION wparam=0x6`」，实际是豆包在连问
> **`IMR_QUERYCHARPOSITION`（wParam = 6）——「光标在屏幕上的哪个像素」**，
> 而每一问都被 `DefWindowProc` 回了 0。输入法拿不到位置 → 合成串摆不出来 →
> 干脆不收字。这才是「豆包打不进字」的直接原因。
>
> 教训：消息号照 `winuser.h` 抄，不要按「看起来连续」推。
>
> #### 改了什么
>
> 1. **回答 `WM_IME_REQUEST`**（`app::answer_ime_request`）：`IMR_QUERYCHARPOSITION`
>    时填好 `IMECHARPOSITION`（光标的屏幕坐标 / 行高 / 客户区矩形）并返回 `TRUE`；
>    光标矩形取自 `AppState::caret_client`（`paint` 每帧写回），并做**合理性检查**
>    （窗口刚建好时那里可能是没意义的矩形，宁可回 0 也不报假位置）。
>    `IMR_COMPOSITIONWINDOW` / `IMR_CANDIDATEWINDOW` / `IMR_RECONVERTSTRING` /
>    `IMR_DOCUMENTFEED` 仍交回 `DefWindowProc`（本程序主动用 `ImmSet*` 摆窗口；
>    整篇文档不在内存里，喂不了）。
> 2. **窗口成为真正的 TSF 应用**（新模块 `crates/shell/src/tsf.rs`）：`ITfThreadMgr` /
>    `ITfDocumentMgr` / `ITfContext` + 自实现 `ITextStoreACP`（只装合成串，打开
>    1 GiB 仍是 O(1)）、`ITfContextView::GetTextExt` 贴候选框、
>    `ITfContextOwnerCompositionSink` 与存储同一对象（TSF 在 `CreateContext` 时直接
>    查 `punk`；手动 `AdviseSink` 会被判 `TS_E_NOOBJECT`）、合成结束一次性走
>    `Editor::insert`。消息循环新增 `run_with_pump_filter`，在 `TranslateMessage`
>    之前问 `ITfKeystrokeMgr`，被吃掉的键整条丢弃。
> 3. **修 `RequestLock` 的协议错误**：原来把 `OnLockGranted` 的失败用 `?` 往外抛，
>    于是 `RequestLock` 本身报错 —— TSF 会认为这个存储的锁机制坏了，之后再也不来
>    要锁（输入法静悄悄地什么都不做）。现在会话结果原样返回并记进日志。
> 4. **给上下文的两个「状态舱」上初值**（`GUID_COMPARTMENT_KEYBOARD_OPENCLOSE` 与
>    `GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION`，见 `tsf::init_compartments`）：
>    应用自建的 TSF 上下文里这两个 compartment 一开始是**空**的 —— 微软拼音把空值当
>    「默认开、中文」，而豆包这类输入法会当成「关闭 / 英文」，于是按键照吃、合成串
>    永远不出来。现在只在**空**时写初值（`openclose=1`、`conversion=1`=中文），
>    用户按 `Shift` 切英文不会被覆盖；每次拿回焦点再核一次。
>    （实测日志：`compartment openclose 空 → 写初值 1`，之后 `已有值 1（保持用户的选择）`）
> 5. **补齐 IMM32 / CUAS 回退路径**（这一版新增）：原来窗口**完全不处理**
>    `WM_IME_STARTCOMPOSITION`(0x010D) / `WM_IME_COMPOSITION`(0x010F) /
>    `WM_IME_ENDCOMPOSITION`(0x010E)，只靠 `WM_IME_CHAR` 一个个字收 —— 于是「先拼
>    拼音再上屏」的输入法在这条路上**什么都不送**。现在：
>    · `GCS_COMPSTR` → 画在光标处（与 TSF 那条路共用 `AppState::composing`）；
>    · `GCS_RESULTSTR` → `ImmGetCompositionStringW` 取出来，投
>      `ScrollOp::CommitText`，走同一个 `insert_committed_text`；
>    · TSF 可用时这三条消息仍交回 `DefWindowProcW`（两条路只留一条，不会双份）。
> 6. **修「上屏两次」**（`ime::CharDeduper`）：处理了 `GCS_RESULTSTR` 之后，输入法
>    还会把同样的字以 `WM_IME_CHAR` 再送一遍（那是给不处理合成串的老程序的兼容
>    路径）。实测微软拼音的顺序是「结果帧 → `WM_IME_CHAR` 你 → `WM_IME_CHAR` 好」，
>    两条路都插就成了「你好你好」。现在记住刚上屏的那串、按字符逐个跳过；
>    不匹配的字符照常插入（只发 `WM_IME_CHAR` 的输入法不受影响）。
> 7. **诊断日志补齐两类线索**：`WM_IME_NOTIFY` 的 `IMN_*`（`IMN_OPENCANDIDATE` 说明
>    候选窗**真的开了** —— 与「输入法没反应」是两种故障）、以及每次窗口拿到焦点时的
>    `imm-status`（`open=` / `conversion=` 的真实值）。实测本机豆包是
>    `open=true conversion=0x1`（开着、中文模式）却仍然不产出合成串。
> 8. **修「上下文被 push 两次」**：`init` 里 push 过一次、`on_focus(true)` 又 push 一次，
>    同一个上下文在文档管理器栈上出现两遍 —— `GetTop` 找「当前上下文」时会拿到重复项。
>    现在只在真正拿到焦点时 push 一次。
> 9. **给存储的每个方法加调用日志**（`tsf-call`），并加了一个**实验开关**
>    `PDC_TSF_VARIANT`（`seed` / `static` / `acp` / `screen`，见 `tsf::variant` 的表）：
>    把存储的几个答案换一种口径再跑一次，用「哪种换法能让某个输入法开始合成」来
>    定位它到底在意哪个答案。实测豆包对**四种换法都无反应**（一次写操作都没有），
>    这排除了「存储答错了」这一大类原因。
> 10. **「输入法吃了键却没送字」不再是一片沉默**：连着 3 个 `VK_PROCESSKEY` 而一个字
>    都没送出来时，状态栏写一句「输入法没送出文字 · Win+Space 换一个 / PDC_IME=imm」，
>    同时 `PDC_IME_LOG` 里留一行 `ime-warn`。此前那种故障的表现是「键盘像坏了」——
>    用户没法判断是编辑器、键盘还是输入法卡住。
>    边界（如实）：TSF 方式下输入法在我们的消息循环**之前**就拿走了键，数不到；
>    这条提示只在 IMM32/CUAS 路径（`PDC_IME=imm` 或 TSF 初始化失败）有效。
> 11. **对照实验：写了一个「最小 TSF 宿主」探针**（`crates/shell/src/bin/tsf_min.rs`，
>    诊断用、不进发行包）。它照 MSDN 示例实现：一个窗口 + 一段缓冲区 + 一百来行
>    `ITextStoreACP`，**不共用编辑器的任何代码**。
>    本机实测（`research/gui-mode/ime-probe-tsf-min.ps1`）：探针的 TSF 会话就绪、
>    输入法确实在跟它说话（`GetStatus` / `GetSelection` / `GetText` / `GetTextExt` /
>    `RequestLock`），但**同样没有一次写操作、没有 `OnStartComposition`**，缓冲区为空。
>    也就是说：**连最标准的最小宿主在本会话里也拿不到豆包的合成串** ——
>    这把「我们宿主写错了」这一大类原因也排掉了（同一个探针里微软拼音正常）。
> 12. **输入法诊断日志改成默认就有**：以前只有设了 `PDC_IME_LOG` 才写，用户照说明操作
>    少一步（双击启动 / 变量设在了另一个窗口）就只拿到一个空文件 —— 真实踩过。现在默认写
>    `%LOCALAPPDATA%\ProjectDocs\log\ime.log`（单文件滚动，超过 1 MiB 重来），第一行就是
>    这条路径；`PDC_IME_LOG=off` 可关。语义由纯函数 `ime::log_mode` 决定，带 4 条单测。
> 13. **`GetText` 的负数 ACP 约定**：输入法用 `-1` 表示「到末尾」（豆包实测就发
>    `GetText [0,-1) req=128`）。原来照字面夹成 `[0,0)`，等于回答「这个文档是空的」——
>    联网/整句输入法很可能因此不作合成。现在把负数解释成边界。
> 14. **存储的 ACP 空间改成「光标前正文 + 合成串 + 光标后正文」**：只装合成串等于告诉
>    输入法「文档是空的」。新增 `State::acp_text` / `to_comp_range` / `comp_start` 与
>    5 条单测（跨三段取文本、越界夹取、写操作只落进合成串）。app 侧的
>    `set_document_provider` 已就位，接上它只差一个「读光标附近字节」的入口。
>    实验开关 `PDC_TSF_VARIANT=doc` 可先塞一段示例正文单独验证这条假设
>    （实测：豆包仍然不动，微软拼音不受影响）。
> 15. 合成串画在光标处（2 px 下划线 + 主题强调色），**不进**文档、不碰撤销栈；
>    `PDC_IME=imm` 一条命令退回纯 CUAS 老路（那条路现在也处理合成串，见第 5 条）。
>
> #### 验证
>
> - 微软拼音（真前台发键，`research/gui-mode/drive-keys.ps1 -Mode input`）：存储依次收到
>   `SetText "n"/"ni"/"ni'h"/…/"你好"` → `OnEndComposition` → 文档里出现「你好」，
>   `Ctrl+S` 后读文件确认；
> - `WM_IME_REQUEST` 现在在日志里有问必答（`ime-req` 行：`pt`、行高、客户区）；
> - **豆包**：本机（本会话）复测仍然只吃键不产出合成串 —— 它加载了
>   `tsf-oime.dll` / `tsf-oime-core.dll`，要了锁、问了光标位置，之后就什么都不做。
>   这一步需要用户在**自己的桌面会话**里跑一次新构建来判定（`PDC_IME_LOG`
>   可以把证据带回来）；
> - IMM32 回退路径（`PDC_IME=imm` + 微软拼音）：`WM_IME_COMPOSITION` 的结果帧进文档，
>   随后的 `WM_IME_CHAR` 被去重 → 文件内容是「你好f4」而不是「你好你好f4」；
> - `cargo test -p projectdocs-shell`：**1262 通过 / 0 失败**（新增 3 条
>   `ime::char_position` 单测 + 9 条 `tsf` 单测）。

> ### 改变：关窗时的未保存确认，从「顶部提示条」改为真正的对话框
>
> **症状/期望**：关闭有未保存改动的窗口时，原来是在正文区顶部显示一条提示条，
> 需要按 `S` / `N` / `Esc`。用户要求的是**弹出对话框**，明确让他选「保存 / 放弃
> 修改 / 取消」。
>
> **修法**（`crates/shell/src/close.rs` 重写 + `view::draw_close_dialog`）：
>
> - 居中卡片：标题「有未保存的改动」、一句说明（带文件名）、三个按钮右对齐一行：
>   `保存(S)` / `放弃修改(N)` / `取消(Esc)`；
> - 键盘：`Tab` / `Shift+Tab` / `←` `→` 移焦点（焦点按钮强调色边框）、
>   `Enter` / `空格` 按下焦点按钮、`S` / `N` 仍是快捷键、`Esc` 取消；
> - 鼠标：按钮可点，hover 变色；点卡片空白处**不**取消（取消只有三条明确路径）；
>   对话框开着时正文区的键盘与鼠标全部不响应；
> - 保存失败**不退出**：对话框再次出现，状态栏给出原因（行为与改版前一致）；
> - **没有**用 `MessageBoxW` / TaskDialog（本项目的窗口过程里禁止嵌套消息循环）、
>   也没有再退回提示条 —— 四条被否掉的方案与理由写在 `close.rs` 模块文档的表格里。
>
> 单测：`close` 的 28 项（布局 / 焦点环绕 / 键映射 / 命中 / DPI）与像素测试
> `close_dialog_pixels_show_a_centred_card_and_three_buttons` 全绿。

> ### 修复：反复输入 / 删除之后编辑器卡死（CPU 100%、窗口无响应）
>
> **症状**：打开一个空文档，反复「输入几个字 → 退格删掉」几轮之后，窗口突然
> 不再响应（任务管理器里 CPU 100%）；继续点击/打字会像「卡死崩溃」，只能结束
> 进程。这正是用户报的第三件事。
>
> **怎么定位的**：本次同时落地的运行时崩溃捕捉（下一条）在真窗口里抓到了
> `hang-*.log`：主线程栈停在
> `PieceTree::line_of_offset` → `record_anchor` → `partition_point`，最近动作
> 是连续的 `edit/refollow`，`doc_len=1 caret=1`。用小程序转储 + 面包屑复现
> 到一条 2000 轮的无窗口压测（`cargo test` 直接挂住）。>
> **根因**（`crates/core/src/piece.rs`）：
>
> 1. `remap_anchors` 在**纯删除**时，把「裂缝之后」的锚点平移到裂缝处，而裂缝处
>    本来就可能已经有一个被保留的锚点 —— 第一版直接 `push`，于是数组里出现
>    **两个相同偏移**，违反 `LineAnchor` 的「偏移升序且唯一」契约；
> 2. `settled_anchor_count` 依赖「确定锚点是数组前缀」。重复偏移让一个确定锚点
>    落在前缀之外；
> 3. `line_of_offset` 每轮都从同一个 `from` 出发；`record_anchor` 把那个前缀外的
>    锚点又「确定」一遍（数组没变），`continue` 回到循环头 —— **原地转**。
>
> **修法**：
>
> - 新增 `push_anchor_unique`：`remap_anchors` 的每个出口都走它，同偏移保留
>   **已确定**的那一份（行号是数出来的；暂定的只有位置）；
> - `record_anchor` 命中同一偏移时把**该偏移上的所有重复项一起定住**（防御
>   旧数据/其它路径再留重复）；
> - `ensure_first_anchor` 不再把「偏移非 0 的首个锚点」覆盖成 0，而是插入一个
>   恒等式锚点，保住原来那份位置信息；
> - `line_of_offset` 加最后一道闸：连续两轮 `from` 相同 → 清空锚点、退回
>   `line_of_offset_without_anchors`（慢但正确）。以后就算再出现锚点数组的
>   不一致，用户也不会再看到「窗口卡死」。
>
> **验证**：
>
> - 新增 `typing_and_deleting_at_the_end_keeps_line_queries_progressing`
>   （2000 轮「输入 a/b/c + 退格」，每键之后查 `line_of_offset`；修前这条测试
>   直接挂住，修后 0.09 s 通过）；
> - 真窗口（200% DPI）：空文档连续 200 轮「输入 4 个字符 → 退格 4 次」，
>   全程 `Responding=True`、CPU 1.95 s、GDI/USER 句柄稳定（11/12）、零崩溃报告；
>   修前同样的操作在第 6 轮左右就产生 `hang-*.log`。

> ### 修复：空文档看不到光标 / 删完内容光标消失
>
> **症状**：双击打开一个 0 字节文件，或者把已有文件的内容全选删掉之后，正文区
> 是空的、**没有光标**；光标闪烁定时器还在跑，但画面上什么都看不到。
>
> **根因**（三层，缺一层都复现）：
>
> 1. 排版层对 0 字节文件排 **0 行**（`TextView` 的既有语义，`--json` 的 `rows`
>    与打开探针都依赖它，不能改）；
> 2. `caret_rect_in` 要求「光标所在行有一个行首」—— `DocSource::line_start(0)`
>    对空文档返回 `None`，于是直接返回 `None`；
> 3. `draw_frame` 画光标前判 `caret_row < rows.len()` —— `rows` 为空时这一条
>    永远不成立，即使光标矩形算出来也不会画。
>
> **修法**（都在**视口层**，排版层一个字未改）：
>
> - 新增 `scroll::ensure_editing_line`：`rows` 为空时补一条「空行」
>   （`line_no = top_line`、`seg = 0..0`、0 列）。判据是「这一屏没有排出行」而不是
>   「文件 0 字节」—— 只有 BOM 的 UTF-16 空文件也覆盖。三处视口入口都调它：
>   打开（`set_content`）、编辑后重排（`rebuild_viewport`）、滚动（`apply_scroll`）；
> - `DocSource::line_start` 对「0 字节文档的第 0 行」返回 `Some(0)` —— 这是
>   编辑面的虚拟空行，不是 `Document` 的行数口径（后者仍是 0 行）；
> - 文件以换行结尾时（`"a\n"`），光标停在文件尾（第 2 行）也有可见落点：
>   `DocSource::with_tail` 只把**光标当前行**按虚拟行回答（行号来自光标，
>   不扫全文），`ensure_editing_tail` 在视口末尾补一条空行。此前 `Ctrl+End` /
>   `↓` 到文件尾时光标会消失，属于同一个 `row.start?` 根因；
> - 新增 `prime_caret`：编辑器在首帧之后才建（T1 预算），所以在打开路径尾部与
>   `rebuild_after_switch` 里按当前视口补算一次光标矩形，并用 `invalidate_later`
>   异步标脏（不把这次补画算进 T3）。
>
> **验证**：新增
> `an_empty_document_still_has_a_visible_caret`、
> `deleting_everything_keeps_the_caret_visible`、
> `prime_caret_gives_an_opened_empty_document_a_caret`、
> `repeated_new_empty_documents_and_delete_all_do_not_hang`（25 轮「新建空文档 →
> 打字 → 全选删除」，空文档始终 `rows == 1` 且 `caret_px.is_some()`）、
> `a_caret_at_the_end_of_a_trailing_newline_is_visible`、
> `a_tail_aware_source_knows_the_virtual_line_at_the_end_of_a_trailing_newline`。
> 真窗口（200% DPI）截图确认：打开 0 字节文件时第 1 行有光标；删空之后光标仍在。

> ### 新增：运行时崩溃捕捉（panic / 未处理异常 / 疑似卡死）
>
> **背景**：发行配置是 `panic = "abort"`，双击启动又没有控制台 —— 崩溃时用户
> 能提供的只有「它崩了」。不稳定阶段不能再靠「再复现一次」。
>
> **落盘位置**：`%LOCALAPPDATA%\ProjectDocs\crash\`（`PDC_CRASH_DIR` 可覆盖；
> 取不到时按 `%APPDATA%` → `%TEMP%` → `.pdc-crash` 回退）：
>
> ```text
> crash-<时间>-<pid>.log   人读报告：消息/位置/当前文件/编辑面状态/最近 96 条动作/调用栈
> crash-<时间>-<pid>.dmp   MiniDumpNormal（所有线程的栈 + 模块表），WinDbg 可直接打开
> latest-crash.log         最近一次（下次启动据此提示）
> latest-crash.json        机器可读一行（脚本/看门狗可消费）
> previous-crash.log       已在下一次正常退出时确认过的报告
> ```
>
> **三条发现路径**：
>
> | 事件 | 发现者 | 留下什么 |
> |---|---|---|
> | Rust `panic!` | `std::panic::set_hook`（`panic=abort` 下仍会执行） | 报告 + `.dmp` + 调用栈 |
> | 访问违例 / 栈溢出 / 除零 | `SetUnhandledExceptionFilter` | 报告 + 带异常指针的 `.dmp`；同时 `SetErrorMode(SEM_NOGPFAULTERRORBOX)` 去掉会阻塞脚本的「程序已停止工作」框 |
> | 主线程死锁 / 死循环 | 看门狗线程 + 消息泵心跳（`PDC_CRASH_HANG_SECS`，缺省 20 秒） | `hang-*.log` + 所有线程的 `.dmp` |
>
> **报告里有什么**：`breadcrumb` 环形缓冲记录最近 96 条动作（打开 / 编辑 / 重排 /
> 滚动，静态标签 + 几个数字，热路径不分配）；原子快照记
> `doc_len / caret / rows / top_line / caret_visible`，外加 GDI / USER 句柄数
> （单进程上限各 10,000，区分「逻辑 bug」与「资源耗尽」）；当前文件、命令行、
> 工作目录、版本与 pid/线程名。打开崩溃目录即可定位「崩之前用户在做什么」。
>
> **下一次启动**：若 `latest-crash.log` 还在（说明上次没走正常退出），状态栏提示
> `⚠ 上次异常退出（崩溃报告已保存）`，stderr 打出完整路径；正常退出后它被改名为
> `previous-crash.log`，不会反复提醒。
>
> **自测**（不需要真的等一次崩溃）：
>
> ```powershell
> $env:PDC_CRASH_DIR = "$PWD\.pdc-tmp\crash-probe"
> $env:PDC_CRASH_PROBE = 'panic'   # 或 av / hang
> cmd /c start /wait "" .\target\debug\editor.exe
> Get-ChildItem $env:PDC_CRASH_DIR
> ```
>
> `panic` / `av` 应当留下 `crash-*.log`（`av` 还有 `.dmp`）；`hang` 在
> `PDC_CRASH_HANG_SECS` 之后留下 `hang-*.log` + `.dmp`。
> 三个自测值都已在真机跑过（panic 的栈能读到 `crash_probe`，AV 报告
> `0xC0000005` + 地址，hang 转储 70 KB）。

> ### 修复：最大化按钮点不动（Win11 贴靠布局把它变成了非客户区）
>
> **症状**：标题栏右上角那个「□」按下去**什么也不发生**；连点两下有时像「跳了一下」。
> 最小化（`—`）与关闭（`×`）都正常，只有最大化这个不行。悬停高亮对它也不起作用。
>
> **根因**：`WM_NCHITTEST` 对它返回 `HTMAXBUTTON`（`0x9`）—— 这是 Win11 贴靠布局的
> 前提（鼠标停在返回这个码的那一块上，系统才弹贴靠候选）。代价是**点击不再走客户区**：
> 窗口过程收到的是 `WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP`，而当时**一条都没处理**，全部
> 交给 `DefWindowProcW`；一个没有真 caption（`WS_POPUP`）的窗口里，默认过程对
> `HTMAXBUTTON` 什么都不做。于是 `WM_LBUTTONDOWN` 永远不到来、`window_button_click`
> 永远不执行。真窗口消息追踪（`PDC_DEBUG_NC=1`）实测到的序列：
>
> ```text
> msg=0x00A0 wparam=0x9    WM_NCMOUSEMOVE   ← 悬停进按钮
> msg=0x00A1 wparam=0x9    WM_NCLBUTTONDOWN ← 按下（旧代码：没人接）
> msg=0x0202 wparam=0x0    WM_LBUTTONUP     ← 松开回到**客户区**（没有 WM_NCLBUTTONUP）
> msg=0x02A2 wparam=0x0    WM_NCMOUSELEAVE
> ```
>
> **修法**（`crates/shell/src/app.rs`）：
> - 补 `WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP` / `WM_NCMOUSEMOVE` / `WM_NCMOUSELEAVE`
>   四条分支：按下记标记 + `SetCapture`，松开执行**同一个** `window_button_click`；
> - **松开真的落在客户区**（上面那行 `0x0202`）时也在 `WM_LBUTTONUP` 入口收掉标记
>   —— 否则按下与松开分在两条消息里，仍然「点了没反应」；
> - NC 区的悬停也接上（`note_chrome_hover` + `TME_LEAVE|TME_NONCLIENT`），
>   于是按钮的 hover 高亮恢复；
> - `window_button_click` 改成用 `refresh_maximized(hwnd)`（调 `IsZoomed`）而不是
>   读缓存 —— 判错一次就是「该还原却再最大化一次」，用户看到的是窗口跳一下。
>
> **验证**：真窗口（200% DPI，`SendMessage` 精确投递 + 真实鼠标事件两种都测）：
>
> ```text
> WM_NCHITTEST：最小化=1(HTCLIENT)  最大化=9(HTMAXBUTTON)  关闭=1  标题行空白=2(HTCAPTION)
> 真实鼠标第 1 次点 (966,70)：zoom False → True    窗口 3864x2184
> 真实鼠标第 2 次点 (3714,18)：zoom True  → False   窗口 1024x640
> 只按下不松开：不变；松开：变 —— 按下态确实在起作用
> ```

> ### 修复：窗口一直在闪烁、字打不进去（光标闪烁每 530 ms 重画整块正文）
>
> **症状**：窗口静止不动也一直**闪**；输入法里敲拼音时更明显（拼音一闪一闪、
> 有时整段消失），中文基本打不进去。英文照常。
>
> **根因**：`blink_caret`（E12 光标闪烁，`caret_blink_ms` 缺省 530 ms）调的是
> `invalidate(hwnd, DirtyRegion::body_only())` —— **整块正文**失效。于是每半秒
> `paint` 先 `FillRect` 把整片正文刷成背景色、再逐行重画文字。两个后果：
>
> 1. **正文整块闪一次**。1024×640 窗口里那是 63% 的面积；最大化到 4K 时单帧
>    十几毫秒，闪得更明显。
> 2. **输入法的合成串被擦掉**。本程序**不处理** `WM_IME_COMPOSITION`（见
>    `crates/shell/src/ime.rs` 的模块文档：只做候选框定位、上屏靠 `WM_CHAR`），
>    所以拼音是**输入法自己画在客户区里**的 —— 应用每半秒把那一块重画一次，
>    拼音就被擦掉一次。而且 `paint` 原来**每帧**都调 `ImmSetCompositionWindow`，
>    输入法于是每半秒被要求重摆一次重画一次：擦 → 摆 → 画，肉眼就是「一直在闪」。
>
> **修法**：
> - `blink_caret` 只失效**光标自己那一小块**（新纯函数 `caret_band_rect`：
>   从行首竖线到光标右缘、只那一行）—— 光标闪烁本来只改变「那根竖条和行首竖线
>   在不在」；
> - `paint` 里的 IME 贴位换成一个 `AppState::ime_point` 缓存，**位置真的变了**才调
>   `ImmSet*`（原来每帧一次）。
>
> **验证**：新增单测 `the_caret_blink_invalidates_the_caret_row_not_the_whole_body`
> （断言失效面积 ≤ 正文带 1/20；把实现换回整块正文立刻红）、
> `the_caret_band_starts_at_the_body_left_edge`、
> `blinking_without_a_caret_rect_falls_back_to_the_whole_body`。
> 真窗口取证据（新增 `PDC_DEBUG_PAINT=1`，把每一帧的裁剪矩形写进 `PDC_DEBUG_FILE`），
> 1024×640、静止 3 秒：
>
> ```text
> 修前（等价于整块正文）：area=413696     ← 每 530 ms 一次
> 修后：            paint: rect=(0,296)-(214,336) area=8560     ×5 次（正好是闪烁节拍）
> ```
>
> 失效面积 **413 696 → 8 560 px（48× 更小）**，且只碰光标那一行 —— 正文与输入法
> 合成串都不会再被整片刷掉。
>
> **如实的边界**：合成串仍然由**输入法**绘制（本程序不做自绘合成串），所以它跟着
> 光标移动时会由输入法自己重画一次；这条修复消除的是「应用每半秒主动擦一遍」。

> ### 修复：「未知发布者」—— 现在有签名了
>
> **症状**：双击 `editor.exe` 弹「打开文件 - 安全警告／发布者：未知发布者」。
>
> **根因**：exe **没有 Authenticode 签名**。那个对话框里「发布者」一行取自签名；
> 它由附件管理器在 `ShellExecute` **之前**弹出，程序自己抢不到前面 —— 所以只能在
> exe 上补签名，`motw.rs` 那条「启动时删掉自己的 `Zone.Identifier`」管不了它。
>
> **修法**：新增 [`sign.ps1`](sign.ps1)：
> 1. 生成一张**自签名代码签名证书**（3072 位 RSA / SHA-256 / 5 年 / EKU=Code Signing），
>    私钥存 `%LOCALAPPDATA%\ProjectDocs\codesign\codesign.pfx`（进不了仓库）；
> 2. 装进 `CurrentUser` 的 `My`、`TrustedPublisher`（发布者信任）、`Root`（链根）——
>    装 `Root` 时 Windows 会强制弹一次「安全警告」，脚本用 `certutil` + 自动确认
>    （`Install-UserRoot`）把它变成非交互；幂等，跑第二遍 0 次确认；
> 3. 用 `Set-AuthenticodeSignature` 签 exe，再复核状态。
>
> **验证**：
>
> ```text
> 签前：NotSigned
> 签后：Valid
> 发布者：ProjectDocs Editor (self-signed)
> TrustedPublisher：在 ✓    Root：在 ✓
> 签名后 editor.exe --version 正常（签名不影响执行）
> ```
>
> **如实的边界**：自签名证书只对**装过它**的机器生效（`certs/ProjectDocs-CodeSigning.cer`
> 随仓库给别的机器用）；要让任何人的机器都默认信任，只能买 OV/EV 证书 —— 这条写在
> README「发行与签名」与 `sign.ps1` 的输出里，不假装自签名能解决。
>
> ### 修复：Markdown 预览的每一行字比自己的行框低了一个 `tmAscent`
>
> **症状**：预览里正文 / 表格 / 引用行的字都往下沉一截；代码块的灰底框**包不住**
> 自己的字（字压到底框下沿、下半截跑到框外）；表格的横线从字中间穿过。
>
> **根因**：`PreviewRow::baseline` 的口径是**基线**（行底往上 4 px），而
> `ExtTextOutW` 的 `y` 是**字符单元的顶边**（默认 `TA_LEFT | TA_TOP`）。
> `draw_preview_panel` 原来直接写 `y + row.baseline` —— 等于把基线当成了单元顶边，
> 每一行的字都往下掉一整个 `tmAscent`（200% 缩放、雅黑 17 px 下 ≈ 26 px）。
> 这是「把 `ExtTextOutW` 的 `y` 当基线」这一族坑的另两处调用点之一；正文 / 行号
> 那一批（上一条）修完之后，预览与搜索结果里各还剩一处。
>
> **修法**：`PreviewFonts` 在 `Resources::new` 里用**一次**内存 DC 把三支字号
> （标题 24 / 正文 17 / 代码 15）的 `tmAscent` 各量一次（拿不到度量时按单元格高度的
> 0.8 估），绘制时用 `y + row.baseline - fonts.ascent_for(row.kind)`；行首符号
> （`•` / `1.` / `☐`）用正文字体的 ascent。三支强调体（粗 / 斜 / 粗斜）与正文同字号
> 同字族，共用 `body_ascent`。行高、折行、滚动、命中口径**一个都没动**。
>
> **验证**：
> - 新增像素回归 `preview_rows_paint_their_glyphs_inside_their_own_bands`：1× 与 2×
>   各画三行（代码块 + 两行正文），断言每一行的墨迹落在它自己的行格里（底缘允许贴到
>   行底 —— 基线的口径就是行底往上 4 px）。
>   造红实验：把 `- ascent_for(...)` 去掉，它立刻报
>   「第 1 行的墨迹 94..128 越出了自己的行格 88..128」。
> - `cargo test --workspace` 全绿。

> ### 修复：搜索结果里「命中那一段」被多画了一份在行下方
>
> **症状**：项目搜索列表里，命中行的那几个字会在**行底下面**再出现半截（同一个字的
> 重影）—— 行内是正常的一行，行外挂着一条同样内容的残字。
>
> **根因**：整行是 `DrawTextW + DT_VCENTER` 画的（GDI 自己把 `tmHeight` 高的字符单元
> 在行矩形里垂直居中），而命中段为了换色要用 `ExtTextOutW` 单独重画一遍。那份代码把
> `y` 算成了**基线**（`top + (高 - tmHeight) / 2 + tmAscent`），可 `ExtTextOutW` 的 `y`
> 是**单元顶边** —— 重画的那一份正好低了一个 `tmAscent`。
>
> **修法**：`y = top + (高 - tmHeight) / 2`，即与 `DT_VCENTER` 完全同一个字符单元顶边。
>
> **验证**：新增像素回归 `the_search_hit_redraw_stays_inside_its_result_row`
> （命中放在列表**最后一行**、`footer_h = 0`，断言行下方只剩底色）。
> 造红实验：把 `+ tm.tmAscent` 加回去，它立刻红。

> ### 修复：正文被画到行格子底部（当前行高亮带 / 选区整体错开一行）
>
> **症状**：当前行高亮带看起来落在它自己那行字的上方 —— 带子上沿压住上一行字的
> 下半截、下沿切在下一行字的字头上；选中文字时选区整体比文字高一行（选区里的字跑出
> 选区、下一行的字反倒被涂上）；正文首行上方还空出一条。
>
> **根因**：`view::Geometry` 的 `baseline_off` 是当**基线**算的
> （`(row_h - line_h) / 2 + tmAscent`），却直接喂给了 `ExtTextOutW` 的 `y`。
> GDI 默认文本对齐是 `TA_LEFT | TA_TOP`：`y` 是**字符单元的顶边**，基线才是
> `y + tmAscent`（实测：30 px 的 Consolas 在 `y = 100` 画 `Hgjy`，墨迹顶就在 100，
> `tmAscent = 26`、`tmHeight = 30`）。于是每行字被整体下推了一整个 ascent
> （200% DPI、40 px 行高时 **31 px** ≈ 0.78 行），而高亮带 / 光标 / 选区 / 鼠标命中
> 全都按行格子算 —— 两套坐标系差了将近一行。实拍（`PrintWindow` + 逐行读像素，
> 200% DPI）：`text_top = 176`、行高 40、带子 `176..216`，而那一行字的墨迹在
> `213..239`。
>
> **修法**：字段改名 `baseline_off` → `cell_off`，值只留「把 `tmHeight` 高的字符单元
> 在 `row_h` 里垂直居中」所差的一半 `(row_h - line_h) / 2`。原来 `GetTextMetricsW`
> 失败时的兜底分支（`row_h - 5×scale`，同样是按基线写的）一并收掉 —— `line_h`
> 自己已经退化成 `LINE_HEIGHT × scale`，两条分支的算式本来就是同一个。
> 三处调用点（正文 / 行号 / 打开失败提示）共用这个偏移，一起修好；行高、行距、
> 命中、`PageDown` 的口径**一个都没动**（字只是回到自己格子中间）。
>
> **验证**：
> - 新增像素回归 `the_current_line_band_encloses_the_glyphs_it_belongs_to`
>   （`crates/shell/src/view/pixel_tests.rs`）：断言三行字的墨迹各自落在自己的
>   行格子里。造红实验：把 `cell_off` 改回 `+ tm.tmAscent`，它立刻报
>   「第 0 行的墨迹 23..35 越出了它自己的行格子 4..24」。
> - 真窗口同一文件、同一光标行（200% DPI）：修前该行墨迹 `373..399` 在带子
>   `336..375` 之外（带子里只有 2 px 字头）；修后 `345..371`，落在带子里
>   （上 9 px、下 4 px），与上一行 / 下一行都不再相压。
> - 鼠标拖选两行的实拍：修前选区 `336..415`，而选区里的字被画在 `413..439`；
>   修后字完整落在选区里。
> - `cargo test --workspace` 全绿（core **398** + shell **1194**（含新增的那一条）+
>   text 226 + benches 5，1 ignored）。

> ### 保存：第四档「尾部原位」+ 全量档写侧 `NO_BUFFERING` + 备份流式写
>
> **① 新增 `SaveStrategy::TailInPlace`（1 GiB 末尾追加 1 字节：1.15 s → 2.6 ms）。**
> 判据只有两条：第一个偏离点 `P <= 文件长度`，且 `[P, 文档长度)` 全由 `Add` 组成
> （尾部不再引用原文）。满足就**就地改写尾部**，不再整份重写 —— 覆盖「在文件末尾敲字、
> 改最后几行、`--pipe --in-place` 追加、AI 往生成物尾部写」这一大类。
> 判据复用 `plan()` 里已有的游标遍历，**不读一个字节**。
> 崩溃安全：动目标文件**之前**先落盘重做日志（`<文件>.pdwal.<pid>`，magic `PDCWAL02`，
> 内容 = 目标长度 + 新字节），崩了重放一遍即可；日志写不出来就保存失败（与全量档
> 需要在同目录建临时文件同一约束）。因此 NFR-2.2 的措辞一并修订为
> 「断电不留**不可恢复**的半成品」。
> **已知边界**：纯截断（文档变短）仍走全量档 —— 缩长度要 `SetEndOfFile`，而被本进程
> 映射着的文件会拒绝它（`ERROR_USER_MAPPED_FILE`），要接它得先做 UI 与保存线程的
> 「交出映射」握手。实测截断本身 0.7 ms，记在待办里。
>
> **② 全量档写侧改用 `FILE_FLAG_NO_BUFFERING`（1 GiB 顺序写 1.22 s → 0.68 s）。**
> 端到端 `save` 基准 p50 **1.63 s → 1.15 s**（1 GiB 中间插 1 字节）。约束是
> 「偏移与长度都必须是 4 KiB 整数倍」：最后一段由「补零 → 写 → 截掉补的字节」处理，
> 报出去的 `bytes_written` 仍是真实字节数；个别过滤器拒绝 `NO_BUFFERING` 时自动
> 退回缓冲写并从 0 重来（结果一样，只是慢一点）。**用户缓冲的地址不需要对齐**
> （实测 NTFS 只校验偏移与长度）。
>
> **③ 崩溃备份改成流式写**（`Document` → 4 MiB 一块 → `BufWriter`）：
> 1 GiB 文档退出时不再分配 1 GiB，峰值额外内存与保存路径同量级。
>
> **④ 新增 `save --only tail` 基准档**，把「末尾追加 1 字节」这条路径也纳入实测
> （`strategy=tail-in-place`、`plan_bytes=1`、`chunks_written=1`）。
>
> **依据**：`research/NTFS-SAVE-FEATURES.md` + `research/ntfs-save-probe.ps1`
> （`FSCTL_INSERT_FILE_REGION` 在公开 API 里不存在；NTFS 无块克隆 —— 卷标志
> `BLOCK_REFCOUNTING=False` 且 ioctl 返回 `ERROR_INVALID_FUNCTION`；
> `NO_BUFFERING` 5 轮交替 A/B；VDL 空洞陷阱 0.44 s→0.002 s）。
>
> **验证**：`cargo test --workspace` 全绿（core **398** + shell **1193** + conformance **20** +
> text 226 + benches 5 …，1 ignored），新增 **9** 条 save 测试并扩写 2 条（含「中间插入仍走全量档」
> 「纯截断仍走全量档」「重做日志布局」「4 KiB 不对齐的尾巴」「空文件里打字」）。
> 基准（同机、`benchdata/s1g.bin`、`--runs 3`）：`--only tail` p50 **2,620 µs**、
> `--only insert` p50 **1,154,335 µs**、`--only equal` p50 188,207 µs。

> ### 修复（输入死锁 / 标签与侧栏文字白底 / 快速打开路径少一个分隔符）+ 用户手册
>
> **① 输入任意可打印字符会让整个窗口死锁（P0）。**
> `WM_CHAR` 的处理里，`char_route(...)` 的参数 `results_is_idle()` / `palette_open()`
> 在持有 `CELL` 锁的闭包内求值，而这两个函数自己又要锁 `CELL` ——
> `std::sync::Mutex` 不可重入，主线程把自己锁死（实测：`WM_KEYDOWN` →
> `TranslateMessage` → `WM_CHAR` → 进程不再响应，CPU 停在 0）。
> 修法：两个谓词在进入 `with_cell` **之前**求值。
>
> **② 标签页 / 大纲 / 预览等面板的文字被画在白色底上（深色主题下像一个个白方块）。**
> 根因是 `fill()` 里的 `FillRect` 会把 `BkMode` 重置成 `OPAQUE`，而本程序从不设
> `SetBkColor`（默认白）。修法：`fill()` 统一在 `FillRect` 之后恢复
> `SetBkMode(TRANSPARENT)`——比在每个面板各补一句可靠，少一处就是一次回归。
>
> **③ 快速打开候选行显示的绝对路径少一个分隔符**（`F:\work\myappsrc\main.rs`）。
> `Catalog::display` 用 `format!("{}{}", root, rel)` 拼路径，`root` 不带尾分隔符。
> 修法：拼接前补 `\`（已存在则不重复），并加一条单测钉住。
>
> **④ 新增 `docs/USER-MANUAL.md`**：面向用户的完整手册（15 章 + 3 个附录、
> 24 张在本版本上真实运行后截取的界面图）。手册同时如实记录了当前版本的
> 已知缺口（预览行距重叠、`theme`/`wrap`/`indent.*` 写了但启动不读回、
> 命令面板绘制、文件树/大纲无键盘导航等）。
>
> **验证**：`cargo test --workspace`（1193 + 226 + 5 passed / 0 failed，另有 1 ignored）；
> 截图脚本在 `.pdc-tmp/manual/`（不入库）。

> ### 测试（文档 ⇄ schema 的守卫）
>
> 新增 `the_docs_cover_every_schema_key_and_the_count_matches`：用 `include_str!`
> 把 `README.md` 与 `research/SETTINGS-PLAN.md` 嵌进测试，断言**每个 schema 键**至少
> 出现在其中一份，并断言 README 的「设置页有 N 项可以直接改」与 schema 的实际可改数
> 一致（N 由 schema 算出，不写死）。
>
> 文档：`SETTINGS-PLAN` 新增「本阶段明确留下的缺口」表 —— 页面内编辑
> `keymap.custom`、页面内导入/导出按钮、JSON 格式、预设更细的差异、
> 会话光标位置，逐条给出理由。
>
> **验证**：`cargo test -p projectdocs-shell`（1192 passed / 1 ignored）。
>
> ### 测试（设置页像素验收第 4 条：列表空白区）
>
> 新增 `settings_list_stops_at_the_last_row_instead_of_painting_stale_bands`：
> 页面容量 8 行、实际只有 3 行时，第 4 行开始必须回到页面底 —— 既不是选中条，
> 也不是上一行残留的底色。这条断言覆盖「按分类 / 搜索过滤后行变少」的视觉风险，
> 那正是自绘列表最容易留下旧像素的地方。
>
> **验证**：`cargo test -p projectdocs-shell`（1191 passed / 1 ignored）；像素验收
> 计数从 12 条更新为 13 条（设置页 4 + 行号槽 2 + 状态栏 2 + 滚动条 1 + 字号 1 +
> 字体族 1 + 关闭格 1 + 单标签 1）。

> ### 新增（P5 第三步：`keymap.preset` 键位预设）
>
> `keymap.preset`（`default` / `vscode`，默认 `default`，**需重启**）成为可改的
> 第 42 个键。
>
> **交付范围（如实）**：两套预设**只差标签切换这一条真的不同**——
> `default` 是 `Ctrl+Tab` / `Ctrl+Shift+Tab`；`vscode` 是 `Ctrl+PageDown` /
> `Ctrl+PageUp`，且**取消** `Ctrl+Tab`（在 VS Code 里它是「最近标签」面板，不是
> 单纯的下一个）。其余 15 个命令两套键位一致，页面说明里就这么写，不编造差异。
>
> **改动**：
> 1. `keymap::Preset`（`from_key` / `key` / `label`）+ `preset_override`；
>    进程级 `set_preset` / `override_for`。
> 2. `app::key_ops`：**自定义 > 预设 > 硬编码**三层顺序；预设可以「取消」一个组合键
>    （返回空 `Vec`），也可以接管（`Override::Run`）。
> 3. 设置页从「未实现」变成可改的枚举行；说明写明两套键位的唯一差别与「需重启」。
>
> **验证**：`cargo test -p projectdocs-shell`（1190 passed / 1 ignored）——
> 预设解析 / 未知名字回落 / `Ctrl+Tab` 取消 / PageDown、PageUp 接管 / `Ctrl+S`
> 不受影响；app 级 `key_ops` 的三条断言；页面编辑（default → vscode）。
>
> ### 测试（设置项 ⇄ 页面的一致性守卫）
>
> 新增 `every_schema_key_is_listed_and_displays_its_default`：遍历
> `settings_schema::SPECS`，要求**每个键**都在设置页出现、当前值非空、默认值能解析、
> `display_value` 有分支；并断言「可改行数 == schema 键数」。
>
> 这条测试把三类长期风险变成 CI 红灯：新增 Spec 忘了加页面行、忘了加显示文案、
> 页面出现没有 schema 的野键。当前 42 个 schema 键全部通过。
>
> 文档：`SETTINGS-PLAN` 新增 §10「一致性验收」—— 三条守卫测试的职责 + 按应用时机
> 分组的验收矩阵（立即生效 29 键 / 重启 6 键 / 下次打开 4 键 / 下次保存 1 键），
> 以及 CLI 导入导出与全部重置的覆盖点。
>
> **验证**：`cargo test -p projectdocs-shell`（1187 passed / 1 ignored）。
>
> ### 新增（P6 第二步：设置页「全部恢复默认」）
>
> `Ctrl+Backspace`（设置页里）成为「全部重置」：删掉设置文件里的**全部已知键**，
> 保留注释、未知键与 `version`。
>
> **改动**：
> 1. `settings_page::Action::ResetAll` + `key_action`（`Ctrl+Backspace`）；页面自己
>    不碰磁盘（`apply` 里是 no-op），由 `app::settings_reset_all` 走写通道。
> 2. 重置用**磁盘上的文件**做底稿（`load_at`），不是页面内存里的模型 —— 页面打开
>    之后用户可能手改过文件，重置不该把那些改动当成自己的底稿再写回去。
> 3. 成功后**关闭页面**并在状态栏说明「已恢复全部默认（部分设置需重启才生效）」；
>    写盘失败时页面与磁盘都不变，状态栏报原因。
>
> **验证**：`cargo test -p projectdocs-shell`（1186 passed / 1 ignored）——
> `Ctrl+Backspace` 的键映射与 `apply` 的 no-op；app 级：已知键被删、未知键 / 注释 /
> `version` 保留、页面关闭、状态栏那句话。README 快捷键行同步。
>
> ### 新增（P6 第一步：版本迁移与设置导入 / 导出）
>
> **交付**：
> 1. `settings::VERSION = 1` + `stored_version` / `migrate`：`version` 缺省按 0 处理，
>    迁移**只做加法**（补版本号，不删键、不改值），更高版本不降级；`load_at` 读入时
>    在内存里补到当前版本，下一次保存自然写回。
> 2. `merge_into`：导入覆盖同名键、导入文件没提到的键保留；未知键原样导入并计数；
>    **已知键的非法值跳过**并带 schema 的错误原句（一次导入不该把设置页变成一片红）。
> 3. `--export-settings <路径>` / `--import-settings <路径>`：在 `args::parse`
>    **之前**处理（不打开窗口）；两个都给 = 先合并再导出；`--import-settings`
>    写到默认位置，`--export-settings` 写当前生效设置。CLI 帮助同步。
>
> **验证**：`cargo test -p projectdocs-shell`（1184 passed / 1 ignored）——
> 迁移幂等 / 不降级、合并的四个计数（updated / added / unknown / invalid）、
> 导出带 `version` 且导入往返、目标原有键保留、读不到的导入文件不动目标、
> CLI 只认这两个开关（缺路径 = 退出码 2）。
>
> ### 新增（P5 第二步：自定义键位真的生效）
>
> `keymap.custom`（文本，默认空 = 不绑）成为 schema 项（**需重启**）。
>
> **改动**：
> 1. `settings_schema::Kind::Text` 增加 `allow_empty` —— `keymap.custom` 的
>    「什么都没绑」就是空串，而不是一个哨兵值。
> 2. `run_window` 把设置文件里那一行装进 `keymap` 的进程级表；`app::key_ops`
>    在硬编码分派**之前**查自定义绑定，命中就返回对应 `Command::ops()`。
>    不带 Ctrl / Alt 的绑定在解析阶段就被拒绝（否则会抢正文输入）。
> 3. 设置页「键位」分类新增只读行：摘要（`2 条，1 行写错，1 处冲突`）与写法说明；
>    改法是在设置文件里写 `keymap.custom=ctrl+shift+p=quick_open;alt+s=save`。
> 4. `RuntimePrefs` 不再是 `Copy`（多了 `String` 字段），`runtime_prefs()` 改为
>    返回 `&'static` 引用。
>
> **验证**：`cargo test -p projectdocs-shell`（1180 passed / 1 ignored）——
> 解析阶段拒收无修饰键绑定、`resolve` 只认已安装的绑定；app 级 `key_ops`：
> 自定义 Ctrl+Shift+U → 撤销命令、Ctrl+Z 仍是撤销、无 Ctrl/Alt 不查表；
> 页面只读摘要与「文本项没有下一个」。
>
> ### 新增（P5 第一步：键位表的纯逻辑与冲突检测）
>
> 新模块 `keymap`：这是键位自定义的**地基**，不含任何窗口 / 按键分派改动。
>
> **交付**：
> 1. 16 个**可重绑**命令的清单（新建 / 打开 / 保存 / 另存为 / 关闭标签 / 退出 /
>    撤销 / 重做 / 查找 / 替换 / 项目搜索 / 文件树侧栏 / 转到行 / 快速打开 /
>    下 / 上一个标签），每个都有设置名、中文名、缺省组合键与对应的
>    `commands::Command`。
> 2. `Chord`：`ctrl+shift+f` 这类写法的解析与 `Ctrl+Shift+F` 显示，修饰键顺序任意；
>    支持字母 / 数字 / F1–F12 / comma / tab / space。
> 3. `parse_custom`：`;` 分隔的 `组合键=命令`，**一行坏数据不影响其余行** ——
>    写错的行进 `issues` 并带原因（语法 / 组合键 / 未知命令）。
> 4. `conflicts`：同一个组合键被**不同**动作抢 → 一条冲突（同一动作写两遍不算）；
>    `Report::summary()` 给设置页一行摘要（`2 条，1 行写错，1 处冲突`）。
>
> **验证**：`cargo test -p projectdocs-shell`（1177 passed / 1 ignored）——
> 每个 Action 的键 / 名 / 命令齐全、缺省组合键互不重复、解析与显示往返、
> 坏数据三分类、冲突去重与摘要。
>
> ### 新增（P4 收尾：文件树是否显示隐藏文件）
>
> `sidebar.show_hidden`（默认关）成为可改的第 41 个键，**立即生效**。至此
> **SETTINGS-PLAN 的 P4 全部交付**（20 项）。
>
> **改动**：
> 1. `filetree` 的 `read_layer` 按开关过滤点开头的名字（默认**不显示**）；
>    开关只在这一个读目录的出口判一次。
> 2. 设置页显示真实开关与来源；改设置时把**已建好的树丢掉**（`run.tree = None`），
>    下一次展开按新值重读 —— 不这样做，屏幕上已有的行会与新设置不一致。
> 3. 测试用真实临时目录（`.env` + `visible.txt`）断言「3 行 → 4 行」，与
>    `FakeFs` 的既有测试不交叉。
>
> **验证**：`cargo test -p projectdocs-shell`（1172 passed / 1 ignored）——
> 树的两种行数、页面（关 → 开）、app 级（落盘 + 全局立即变 + 树被丢弃）。
>
> ### 新增（P4：遍历是否遵守 `.gitignore`、大纲解析上限）
>
> `tree.respect_gitignore`（默认开）与 `outline.max_bytes`（1–64 MiB，默认 1）成为
> 可改的第 39 / 40 个键，**立即生效**。
>
> **改动**：
> 1. `traverse` 新增进程级开关并让 `Options::default()` / `Options::quick_open()` 读它：
>    文件树、快速打开、项目搜索用**同一份**遍历选项，关掉之后被忽略的文件也会出现在
>    三处（`Options` 里那个「给显式要看被忽略文件留的路」现在有 UI 了）。
> 2. `outline` 的 `MAX_BYTES` 改成进程级可设置值（按 MiB 设置，夹 1–64），读文件时
>    用它；`truncated` 的判据跟着同一个数。
> 3. 设置页两项显示真实值与来源；说明里写明范围与「立即生效」。
>
> **验证**：`cargo test -p projectdocs-shell`（1169 passed / 1 ignored）——
> `Options::default` / `quick_open` 跟随开关、大纲上限上下界夹紧；页面编辑与显示；
> app 级「落盘 + 两个全局立即变」。
>
> ### 新增（P4：链式查询的两个预算）
>
> `search.project_max_files`（100–50,000，默认 2000）与
> `search.project_max_bytes`（1–64 MiB，默认 1）成为可改的第 37 / 38 个键，
> **立即生效**。
>
> **改动**：
> 1. `chain` 的两个常量改成进程级可设置值：`max_files_scanned()`（夹 100–50,000）与
>    `max_bytes_per_file()`（按 MiB 设置，夹 1–64 MiB）。
> 2. `#文本` / `@符号` 的扫描与候选排序都读这两个函数（同一个数管两处），撞界仍
>    如实写 `truncated`。
> 3. 设置页从「内置常量」变成可改，显示真实值与来源，说明里写明范围与「立即生效」。
>
> **验证**：`cargo test -p projectdocs-shell`（1165 passed / 1 ignored）——
> 缺省 2000 / 1 MiB、上下界夹紧（100 / 50,000、1 / 64 MiB）；页面（2000 → 2001 个
> 文件、1 → 2 MiB）；app 级「落盘 + 两个全局立即变」。
>
> ### 新增（P4：结果列表的上下文行）
>
> `search.context_lines`（0–5，默认 0）成为可改的第 36 个键，**立即生效**。
>
> **改动**：
> 1. `results` 的行模型从「一处命中一行」扩成「`2c+1` 个虚拟行」：命中行上下各
>    `c` 行上下文（`c = 0` 时与旧实现逐字等价）。`rows_to_count` 与 `rows` 读**同一个**
>    `context_lines()`，滚动 / 翻页 / 选中不会错位。
> 2. 上下文行与命中行**共用同一个 index**：点上下文行 = 跳到那一处命中。
>    `List::navigation(row)` 按 `row / (2c+1)` 换算 —— 这条换算只有一处。
> 3. 第 1 行命中的上方没有上下文：仍然占一个空行（行数与计数同源），不额外读盘。
> 4. 设置页新增 `N 行` 与来源；改完立即重排结果列表。
>
> **验证**：`cargo test -p projectdocs-shell`（1162 passed / 1 ignored）——
> 缺省 0 行者不展开、`c = 1` 时 2 处命中 → 6 行、上下文行与命中行 index 相同、
> 第 1 行上方是空行、`navigation()` 三行落到同一命中；页面（0 → 1 行）；
> app 级（落盘且立即生效）。
>
> ### 新增（P4：启动恢复上次的标签）
>
> `restore_session`（默认关）成为可改的第 35 个键（**需重启**）。
>
> **交付范围（如实）**：恢复**标签列表 + 活动标签**；**光标位置暂不恢复**
> （设置页说明与 README 都这么写）。
>
> **改动**：
> 1. 新模块 `session`：`%LOCALAPPDATA%\ProjectDocs\session.txt`，格式
>    `active N` + 一行一个路径；先写 `.tmp` 再改名（不会读到半份文件）；
>    最多 20 个标签；解析失败按「没有会话」处理（宁可少恢复，不因一行坏数据全丢）。
> 2. 退出时写会话（只收**有路径**的缓冲；无标题标签不进去）；启动时逐个
>    `open_into_window` 恢复，不存在的文件跳过，活动标签按**路径**找回。
> 3. 基准模式（`--quit-after-first-frame` / `--quit-after-first-message`）**不恢复**，
>    于是 T1/T3 的启动路径没有变化。
> 4. 页面：这一项从「未实现」变成可改，应用时机标注「需重启」。
>
> **验证**：`cargo test -p projectdocs-shell`（1159 passed / 1 ignored）——
> `session` 往返 / 坏数据 / 20 条上限 / 临时文件落盘；app 级「三个文档 + 活动标签
> 的快照」与「改设置立即更新开关」；页面（关 → 开 + 说明里必须写着光标不恢复）。
>
> ### 新增（P4：是否记住窗口位置 / 尺寸）
>
> `window.remember_geometry`（默认开）成为可改的第 34 个键，**立即生效**。
>
> **改动**：
> 1. `window.txt` 的写入与恢复各加一道开关（进程级，启动装一次、改设置立即更新）：
>    关掉之后**既不写也不读**，连目录都不建 —— 这套行为本来就是「E14」的既有能力，
>    缺的只是一个能让用户关掉它的设置。
> 2. 设置页在这一项上原本写死 `开（window.txt）`；现在显示真实开关与来源，
>    说明里写清「关掉之后两边都不读写 window.txt」。
>
> **验证**：`cargo test -p projectdocs-shell`（1152 passed / 1 ignored）——
> 页面（开 → 关，应用时机「立即」）；app 级「落盘且全局立即变」；
> 既有的 `window_geometry_round_trips_and_rejects_tiny` 保持不变。
>
> ### 新增（P4：同时可见的标签槽位上限）
>
> `tabs.max_visible`（1–20，默认 20 = 不额外限制）成为可改的第 33 个键，
> **立即生效**。
>
> **改动**：
> 1. `tabbar` 新增进程级上限与 `max_visible()` / `set_max_visible()`（夹 1–20）。
> 2. `layout_in_active_with_single` 按 **`n.min(上限)`** 摊宽度：上限 3 时三个槽位
>    摊满整条，而不是只占前三个窄槽、右边留空；`first` 仍按「让活动标签可见」滚动，
>    于是「活动标签是第 6 个、上限 3」→ 窗口 `[3, 6)`。
> 3. 设置页显示 `N 个` 与来源；改完立即重排（整窗脏一次）。
>
> **验证**：`cargo test -p projectdocs-shell`（1150 passed / 1 ignored）——
> 纯测试：1200 px 下 6 个标签在缺省时全部可见、上限 3 时只画 3 个且 `first = 3`、
> 活动标签在前时不滚动、上限按 1–20 夹；页面（20 → 19 个）；app 级（落盘且立即生效）。
>
> ### 新增（P4：单文档是否显示标签槽位）
>
> `tabs.show_single`（默认关）成为可改的第 32 个键，**立即生效**。
>
> **改动**：
> 1. `tabbar` 新增进程级开关与纯判据 `shows_tab_strip(count)`：
>    多文档永远是标签栏；单文档看设置。
> 2. `layout_in_active_with_single(..., allow_single)`：`true` 时单文档也排出一个
>    槽位；`layout_in_active` 保持旧契约（`allow_single = false`），所以单测与
>    `layout_in` 的「单文档不分配槽位」断言一条都没改。
> 3. `app` 建 chrome band 的分支改用 `tabbar::shows_tab_strip(len)`，并把
>    `show_single` 传给布局；打开后单文档走与多文档**同一套**槽位 / 关闭格 / 悬停语义。
> 4. 新增像素验收：单标签槽位的底色必须是 `tab_active_bg`（不是标题单元）。
>
> **验证**：`cargo test -p projectdocs-shell`（1147 passed / 1 ignored）——
> `shows_tab_strip` 的三种计数、页面（关 → 开）、app 级「落盘且全局立即变」、
> 单标签槽位像素。
>
> ### 新增（P4：单文档搜索的命中保留上限）
>
> `search.max_hits`（100–1,000,000，默认 1,000,000）成为可改的第 31 个键，
> **立即生效**。这是本轮唯一跨 crate 的改动。
>
> **改动**：
> 1. `core::SearchJob::spawn_with_max_hits(source, pattern, max_hits)` 新增；原
>    `spawn` 变成「用 `MAX_HITS` 调它」的简写。上限进 `JobState`，`publish` 读它
>    （`max_hits.max(1)`：0 会让结果静默变空）。
> 2. 计数 `hit_count` **不受**上限影响——「共 N 处」仍准确，只有 `hits` 向量被截断，
>    并如实置 `truncated`。
> 3. shell 侧：`search_panel::max_hits()` / `set_max_hits()`（夹 100–1,000,000），
>    两处 `SearchJob` 启动都改用带上限的构造；启动装一次、改设置立即更新。
> 4. 设置页原先拿 `results::MAX_MATCHES`（20000，项目搜索的另一个上限）当这一项的
>    值，现在改为真实值 `N 处` 与来源，说明里写清「计数仍准确」。
>
> **验证**：`cargo test -p projectdocs-shell`（1143 passed / 1 ignored）与
> `cargo test -p projectdocs-core`——核心单测「300 处、上限 3 → 保留 3、计数 5」；
> app 级「300 处、设置 100 → 命中恰好 100、计数 300」；页面与落盘。
>
> ### 新增（P4：预览是否跟随正文）
>
> `preview.sync_scroll`（默认开）成为可改的第 30 个键，**立即生效**。
>
> **改动**：
> 1. 预览刷新时的 `follow` 改成 `state.follow && preview::sync_scroll()`：
>    `false` 时预览**完全不跟随正文**（与「在预览上滚过一格」之后同一个形状），
>    用户滚到哪就停在哪。
> 2. 开关是进程级布尔（启动装一次、改设置立即更新）；「在正文滚一格 → 回到跟随」
>    这条交互不受影响，只是关掉设置时它不再生效。
> 3. 设置页从「内置常量 开（单向）」变成可改的开关，说明里写明「关掉之后预览停在
>    你滚到的地方」。
>
> **验证**：`cargo test -p projectdocs-shell`（1140 passed / 1 ignored）——
> 缺省为开；页面（开 → 关，应用时机「立即」）；app 级「落盘且全局立即变」。
>
> ### 新增（P4：预览面板宽度）
>
> `preview.width`（240–900，默认 560）成为可改的第 29 个键，**立即生效**。
>
> **改动**：
> 1. `preview` 的缺省宽度从 `const PANEL_WIDTH` 改成进程级可设置值
>    （`panel_width_setting()` / `set_panel_width()`）。
> 2. `panel_width` 同样拆出纯内核 `panel_width_for(want, client, scale)`：分屏放不下
>    正文时仍然返回 `0`（= 整窗预览），这条语义没有改变。
> 3. 范围取 **240–900** 而不是规划里的 240–1200：引擎的 `MAX_PANEL_WIDTH` 就是 900，
>    写到 1200 也不会真的更宽 —— 页面只提供**真的会生效**的范围。
> 4. 设置页显示 `N px` 与来源；改完立即重排。
>
> **验证**：`cargo test -p projectdocs-shell`（1137 passed / 1 ignored）——
> 纯内核（下界 240 / 上界 900 / 200% 下按窗口一半 960 / 放不下正文 = 0 / 缺省 560）；
> 页面（560 → 561 px）；app 级「落盘、`panel_width_setting()` 立即变、
> `panel_width()` 同源生效」。
>
> ### 新增（P4：侧栏宽度）
>
> `sidebar.width`（120–600，默认 240）成为可改的第 28 个键，**立即生效**。
>
> **改动**：
> 1. `filetree` 的缺省宽度从 `const PANEL_WIDTH` 改成进程级可设置值
>    （`panel_width_setting()` / `set_panel_width()`，夹 120–640）。
> 2. `panel_width` 拆成「读设置的薄壳」+ 纯内核 `panel_width_for(want, client, scale)`：
>    窗口窄时仍然退化成客户区的一半（一条判据管绘制与命中，不会出现「画 320、
>    点在 240」）。
> 3. 设置页显示 `N px（文件树）` 与来源；改完立即重排（整窗脏一次）。
>
> **验证**：`cargo test -p projectdocs-shell`（1134 passed / 1 ignored）——
> 纯内核的上界 640 / 窄窗一半 / 0 宽 / 200% 缩放；页面编辑与显示；
> app 级「落盘、`panel_width_setting()` 立即变、`panel_width()` 同源生效」。
>
> ### 新增（P4：标签关闭格的显示时机）
>
> `tabs.close_button`（active / always / hover，默认 active）成为可改的第 27 个键，
> **立即生效**。
>
> **改动**：
> 1. `tabbar` 新增 `CloseButtons` 与 `close_visible(mode, i, active, hover)`：
>    - `active`（缺省）= 活动标签 + 悬停标签（今天的形状）；
>    - `always` = 每个标签都画；
>    - `hover` = 只有鼠标下的那个标签。
> 2. **绘制与命中读同一个数**：`view::draw_tab_strip` 与 `app` 的鼠标路径都调
>    `tabbar::close_buttons()`（进程级，启动装一次、改设置立即更新）—— 用户不会点到
>    看不见的关闭格，也不会看见点不到的关闭格。
> 3. 单文档「活动标题单元」的关闭格**始终显示**：没有标签栏时它是唯一的鼠标关闭入口。
> 4. 新增像素验收：同样两个标签，`always` 下非活动标签的关闭格里也必须有 ✕ 墨迹
>    （`active` 下那一格是纯背景）。
>
> **验证**：`cargo test -p projectdocs-shell`（1131 passed / 1 ignored）——
> 可见性真值表（三种模式 × 活动/悬停）、`hit_test_with_mode` 的三种结果、
> 像素墨迹对比；页面循环与显示（活动 + 悬停 → 始终 → 仅悬停）；
> app 级「改完落盘且全局立即变」。
>
> ### 新增（P4：新搜索的三个默认开关）
>
> `search.default_case_sensitive` / `search.default_whole_word` /
> `search.default_regex`（默认都关）成为可改的第 24–26 个键，**立即生效**。
>
> **语义**：三项只在**新开搜索条**那一刻生效；搜索条里的 `Alt+C` / `Alt+W` /
> `Alt+E` 仍可逐次覆盖 —— 与「新缓冲默认保存格式」同一条纪律：全局默认不改写
> 用户刚做过的选择。
>
> **改动**：
> 1. `search_panel` 新增进程级默认值（`set_defaults` / `defaults` /
>    `defaults_from_settings`）与 `Panel::set_defaults`（直接赋值三个布尔，
>    不走 `toggle_*` —— 那三个方法还会动焦点与错误缓存）。
> 2. `open_search` 在**建好面板、复用上一次查询之后**套用默认值，再起搜索任务：
>    被复用的查询与默认值互不覆盖。
> 3. 设置页三项从「内置常量」变成可改，显示来源（设置文件 / 默认值）与「立即生效」。
>
> **验证**：`cargo test -p projectdocs-shell`（1126 passed / 1 ignored）——
> 默认值映射（全开 / 缺省全关）与 `Panel::set_defaults`；页面编辑与显示；
> app 级「改完设置后新开的搜索条带上了大小写敏感、没改的那项保持默认」。
>
> 顺带修掉一条**测试顺序**导致的随机红：`the_outline_key_is_shadowed_by_the_close_prompt_only`
> 会读进程级 `tab_drag_active()`，却不拿 `with_cell_test()` 锁 —— 并行的拖标签测试
> 正好处在「已 `Some`」的那一瞬间时，`Ctrl+Shift+O` 会被当成拖标签期间而吞掉。
>
> ### 新增（P4 起步：最近文件条数 / 切回窗口刷新文件树）
>
> `recent.max`（1–50，默认 30）与 `tree.refresh_on_activate`（默认开）成为可改的
> 第 22 / 23 个键，**立即生效**。
>
> **改动**：
> 1. `recent` 的条数上限从 `const MAX_ENTRIES` 改成进程级可设置值
>    （`max_entries()` / `set_max_entries()`，夹 1–50）；解析、`touch`、`merged`
>    三处截断都读同一个数，于是「列表里到底几条」不再取决于调用点。
> 2. `tree.refresh_on_activate = false` 时不发 `RefreshTreeFromDisk`：切回窗口
>    不再重读目录（大目录 / 网络盘上这一条很贵），文件树保持切走前的样子。
> 3. 两项都住在进程级开关里（`parse` / `WM_ACTIVATE` 拿不到 `WindowRun`），启动装
>    一次、设置页改完立即更新。
>
> **验证**：`cargo test -p projectdocs-shell`（1123 passed / 1 ignored）——
> 上限夹紧纯函数与默认值；页面编辑与显示（30 条 → 31 条、开 → 关）；
> app 级「落盘、`max_entries()` 与树刷新全局立即变」。
>
> ### 新增（P3 收尾：自动保存）
>
> `auto_save`（off / after_delay / on_focus_lost，默认关）与 `auto_save_ms`
> （200–60000，默认 1000）成为可改的第 20 / 21 个键，**立即生效**；P3 到此全部交付。
>
> **改动**：
> 1. **去抖定时器**：`after_delay` 模式在每次编辑 / 滚动（`refollow`）之后重置一个
>    窗口定时器（id 3），到点再由主循环真正保存 —— 于是「停止输入 N ms」是**最后
>    一次动作**之后 N ms，而不是第一次编辑之后。
> 2. **复用 Ctrl+S 的路径**：自动保存不另写一套写盘逻辑，直接调 `start_save`，
>    写出的字节（含保存前整理、转码目标）与手动保存完全一致。
> 3. **三条判据**（纯函数 `autosave_should_run`）：有改动、有真实路径（无标题标签
>    没有目标）、没有正在跑的保存任务（不排队，不跟用户 Ctrl+S 抢文件）。
> 4. **失焦保存**：`WM_ACTIVATE` 失活时只记一个原子标志，主循环再按
>    `on_focus_lost` 模式决定要不要保存（窗口过程里不做 IO）。
> 5. 设置页里这一项从「未实现」变成可改，显示「关 / 停止输入后 / 失焦时」与毫秒数。
>
> **验证**：`cargo test -p projectdocs-shell`（1120 passed / 1 ignored）——
> 判据真值表（模式 × 脏 × 无标题 × 保存中）与名字往返；页面编辑与显示；
> app 级「关着到点不写 / after_delay 到点真的起保存任务 / 失焦只在失焦模式动手 /
> 改设置立即更新 `autosave_ms` 与模式」。
>
> ### 新增（P3：保存前整理 —— 去行尾空白 / 补最后换行）
>
> `trim_trailing_whitespace_on_save` 与 `ensure_final_newline`（默认都关）成为可改的
> 第 18 / 19 个键，**立即生效**。
>
> **改动**：
> 1. `save_format::clean_for_save` 是纯函数：按行删掉 `\n` / `\r\n` / `\r` 之前的
>    空格与制表符；补最后换行时**用文件自己的行尾风格**（出现 `\r\n` 就补 `\r\n`，
>    只有 `\r` 就补 `\r`）。空文件与「已经有换行」的情况一个字节都不动。
> 2. 整理发生在**缓冲区**上、且是**一个可撤销单元**（一次 `Document::replace`）：
>    保存管线因此仍能走等长原位写；用户 `Ctrl+Z` 能退回整理之前。
> 3. `Ctrl+S`、转码保存、`另存为` 三条路径都先整理（同一份缓冲区，写出的字节
>    不会因入口不同而不同）。主光标夹到新长度、多余光标清空（整理会改变每行长度）。
> 4. 只对 **≤ 32 MiB** 的文档做（整理要读全文；超过就按未启用处理，页面说明里写着）。
>    两项都关时保存路径零读零写。
>
> **验证**：`cargo test -p projectdocs-shell`（1116 passed / 1 ignored）——
> 纯函数覆盖 LF / CRLF / CR、行首空白不动、空文件、已有换行、两项同开；
> app 级「关着不动 / 开着整理成 `a\nb\nc\n` / 撤销退回 / 只翻被改的那一项」。
>
> ### 新增（P3：退出备份开关与保留天数）
>
> `backup_on_exit`（默认开）与 `backup_keep_days`（1–365，默认 30）从「内置常量」
> 变成可改的第 16 / 17 个键，**立即生效**。
>
> **改动**：
> 1. `recovery` 的保留天数从 `const STALE_DAYS` 改成进程级可设置值
>    （`stale_days()` / `set_stale_days()`，夹在 1–365）；「太老」的判据抽成纯函数
>    `is_stale(age_days, days)`，「恰好 30 天不算老、31 天才算」被单测钉住。
> 2. 退出备份前先看 `backup_on_exit`：关掉之后 `write_exit_backup_at` 直接返回
>    `None`（不读全文、不写盘）——「退出时不为脏文档付 0.5–1 s 全文读」现在是
>    用户可选的。
> 3. 两项都住在进程级开关里（退出路径与首帧后的「发现可恢复备份」拿不到
>    `WindowRun`），启动随 `RuntimePrefs` 装一次，设置页改完立即更新。
> 4. 页面显示来源（设置文件 / 默认值）与应用时机（立即）。
>
> **验证**：`cargo test -p projectdocs-shell`（1110 passed / 1 ignored）——
> 保留天数纯判据（边界 30/31、上下界夹紧）；页面编辑与显示（开→关、30 天→31 天）；
> app 级「关掉后退出路径真的不写备份、文件名与保留天数落盘且全局立即更新」。
>
> ### 新增（P3 起步：新缓冲的默认保存编码 / 行尾）
>
> `save_encoding_target`（auto / utf8 / utf8-bom / utf16le / utf16be）与
> `save_eol_target`（auto / lf / crlf / cr）从「计划」变成可改的第 14 / 15 个键。
>
> **语义**：这两项是**新开 / 新建缓冲的初始 `SaveFormat`**。`auto` = 保持源格式
> （今天的行为）；其余值 = 该缓冲第一次保存就按它转码（仍受 `convert_limit_mb`
> 上限约束）。命令菜单里显式选的格式仍逐缓冲覆盖它 —— 全局默认不该改写用户刚刚
> 做过的选择。
>
> **改动**：
> 1. `save_format` 新增白名单（`ENCODING_TARGETS` / `EOL_TARGETS`）、
>    设置名 → `Encoding` / `Basic` 的映射、`defaults_from_settings`（纯函数）与
>    进程内的 `defaults()` / `set_defaults()`。
> 2. `Buffer::new` 的 `save_format` 从 `default()` 改成 `defaults()`：打开的文件与
>    新建标签都按设置初始化；已经在编辑的缓冲保留自己的选择。
> 3. 启动时随 `RuntimePrefs` 装一次；设置页改完用**同一份 Store 底稿**刷新
>    （不重新读盘，避免「页面上的值」与「新缓冲拿到的格式」来自两个时间点）。
> 4. 非法值（手改坏的文件）按 `auto` 处理，启动不会因为一行坏设置就改用户文件格式。
>
> **验证**：`cargo test -p projectdocs-shell`（1107 passed / 1 ignored）——
> `save_format` 映射 / 白名单 / 非法值回落 / 默认仍为 plain；页面循环与显示
> （`自动（保持源编码）` → `UTF-8`、`CR`）与 app 级（落盘、`defaults()` 立即变、
> 应用时机标「下次打开」）各一条。
>
> ### 新增（设置页 P2：字体族，P2 收尾）
>
> `font.family` 从「内置常量」变成可改的第 13 个键（重启生效），P2 的全部可调项
> 到此接入完毕。
>
> **改动**：
> 1. `FontMetrics` 增加 `family`：正文字体与行号字体都按它建；字体度量缓存的键
>    扩成 `(scale, 字号, 字体族)`。
> 2. **白名单**：`consolas` / `cascadia` / `courier`（设置值名 → GDI 字体名）。
>    排版层按等宽假设算列宽与点击列号，让用户写一个比例字体会立刻打破这条假设；
>    P2 没有文本输入控件，白名单同时是「可发现」与「不撒谎」。白名单之外的值
>    在启动读取与 `FontMetrics::clamped` 两处都回落 Consolas。
> 3. 文件里存**设置值名**（`font.family=cascadia`），页面显示 GDI 字体名
>    （`Cascadia Mono`）—— 与 `indent.style` 的 `language`/`按语言` 同一套做法。
> 4. 重启生效：schema 写 `Apply::Restart`，页面显示「需重启」，`settings.txt`
>    立即落盘。
>
> **验证**：`cargo test -p projectdocs-shell`（1103 passed / 1 ignored）——
> 白名单三个字体逐一看图（每帧都有字、列宽为正）；映射与夹紧单测（未知字体名
> 回落、GDI 名往返）；页面（循环到 `Cascadia Mono`、文件里存 `cascadia`）与
> app 级（落盘、本次运行字体族不变）各一条。
>
> ### 新增（设置页 P2：正文字号 / 行高，重启生效）
>
> `font.size`（8–32，默认 15 px）与 `font.line_height`（12–48，默认 20 px）从
> 「内置常量」变成可改的第 11 / 12 个键。
>
> **改动**：
> 1. 新增 `view::FontMetrics { size_px, line_height_px }`：**行高 = max(行距, 字号)**
>    —— 行高必须容得下字体本身，绘制（`Geometry::measure`）与命中
>    （`body_metrics` / `scaled_line_height`）都读这一条，于是「屏幕上一行多高」
>    与「PageDown 走几行」永远是同一个数。
> 2. 正文字体在每帧的 `Resources::new` 里按 `frame.font` 建（字号 × DPI）；
>    字体度量缓存的键从 `scale` 扩成 `(scale, 字号)`，不会把旧字号的度量用在
>    新字号上。
> 3. 首帧前从 `settings.txt` 读一次（`RuntimePrefs` → `view::set_font_metrics`），
>    启动即按用户字号排版。
> 4. **重启生效**：字号 / 行高参与字体对象、行高、列宽、光标换算与各侧栏容量，
>    运行期换字号要重算的缓存比状态栏还多；schema 写 `Apply::Restart`，页面显示
>    「需重启」，`settings.txt` 立即落盘。
>
> **验证**：`cargo test -p projectdocs-shell`（1099 passed / 1 ignored）——
> 像素测试同样高度下「大字号 = 字更宽 + 列数更少 + 行数更少」；夹紧规则单测
> （行距 < 字号时按字号、范围夹紧）；页面（`16 px` / `Apply::Restart`）与 app 级
> （落盘、本次运行字号不变）各一条。
>
> ### 新增（设置页 P2：滚动条宽度）
>
> `scrollbar.width`（8–24，默认 14）从「内置常量」变成可改、立即生效的第 10 个键。
>
> **改动**：
> 1. `scrollbar::layout_with_width(..., width)` 让轨道宽度由调用方给；缺省
>    `layout` 仍走常量（既有单测一个不改）。轨道 / 拇指矩形都按同一宽度算。
> 2. `Frame::scrollbar_width` 决定这一帧画出来的宽度；命中用的是**这一帧缓存下来**
>    的矩形（`FrameStats.scrollbar`），两者天然同宽。改设置 → `view::set_scrollbar_width`
>    → 重画一帧即生效。
> 3. 启动时读一次（`RuntimePrefs`），首帧就是用户设置的宽度。
> 4. 设置页该项可编辑（`←→` 改、`Backspace` 恢复默认），页面显示 `N px`。
>
> **验证**：`cargo test -p projectdocs-shell`（1095 passed / 1 ignored）——
> `scrollbar` 单测覆盖 8 / 14 / 24 三种宽度的轨道与拇指边界、缺省 `layout` 与
> 显式给 `WIDTH` 完全一致；像素测试断言 `FrameStats.scrollbar` 的轨道宽度等于帧字段；
> 页面与 app 级各一条（改设置 → 落盘 → 全局宽度立即变 → 页面显示 `15 px`）。
>
> ### 新增（设置页 P2：状态栏开关，重启生效）
>
> `show_status_bar`（默认开）从「未接线」变成可改的第 9 个键。
>
> **取舍**：状态栏高度参与大量布局缓存（`page_rows`、四个侧栏容量、状态栏各段
> 命中矩形、顶部通道、鼠标命中换算）。运行期把它改成 0 需要重算这些缓存并处理
> 「页面底部多出 34 px」的所有分支，P2 先做成**诚实的重启项**：schema 写
> `Apply::Restart`、页面显示「需重启」、`settings.txt` 立即落盘，下次启动生效。
>
> **改动**：
> 1. `view::status_bar_height(scale, show)` 是纯函数（关掉 = 0）；`draw_frame`
>    用它算状态栏高度，`Frame::show_status_bar` 决定画不画 —— 两帧像素对比
>    （关掉时窗口底部是正文底、`status_bar_height == 0`）钉住这条。
> 2. 启动时 `run_window` 从 `settings.txt` 读一次并 `view::set_show_status_bar`；
>    之后所有 `scaled_status_bar_height` 调用点自动一致（正文高度、侧栏容量、
>    状态栏命中、设置页几何都从这一个函数来）。
> 3. 设置页该项可编辑（`←→` 改、`Backspace` 恢复默认），应用时机显示「需重启」。
>
> **验证**：`cargo test -p projectdocs-shell`（1091 passed / 1 ignored）——
> 像素测试两帧对比 + 纯函数两种取值 + app 级「改设置 → 落盘 false → 本次运行
> 布局不动（重启项）→ 页面显示关」。`cargo test -p projectdocs-conformance` 10 passed。
>
> ### 新增（设置页 P2：行号槽开关）
>
> `show_line_numbers`（默认开）从「内置常量」变成可改、立即生效的第 8 个键。
>
> **改动**：
> 1. `Geometry::measure` 与 `body_metrics` 是**同一段**槽宽计算：关掉行号时一起把
>    `gutter_w` 算成 0、正文左缘退到左侧内边距 —— 两处若只改一处，「点到的列」会
>    偏一整段槽（56 px 以上）。行号槽底色与数字字形也一起不画（否则会留下一条
>    没有数字的灰带）。
> 2. 开关住在 `AppState`：绘制侧（`Frame::show_line_numbers`）与命中侧
>    （`view::body_metrics`）读同一个字段；列数、光标像素、选区在 `refollow` 里
>    按新槽宽重算。
> 3. 首帧前读一次 `settings.txt` 时也带上它（`RuntimePrefs`；纯值、无 IO 影响）。
>    运行期修改走 `AppState`，不写进程级全局 —— 并行的单测不会互相污染。
>
> **验证**：`cargo test -p projectdocs-shell`（1088 passed / 1 ignored）——
> 像素测试比较「显示 / 隐藏」两帧：槽底色消失、左上角变正文底、`gutter_width`
> 与列数按预期变化；命中侧槽宽同步为 0；app 级「改设置 → 盘上落 false → 镜像
> 变 false → 再改回 true」。
>
> ### 新增（设置页 P2：滚轮行数 / 光标闪烁可改，启动时读一次设置）
>
> 两项「改完立刻能感觉到」的运行时偏好从内置常量变成可改：`mouse_wheel_lines`
> （1–20，默认 3）、`caret_blink_ms`（200–2000，默认 530）。
>
> **改动**：
> 1. 滚动步长与光标闪烁间隔不再是 `const`：`WindowRun` 新增 `wheel_lines` /
>    `caret_blink_ms` 两个字段（`settings_page` 的快照、`translate_scroll`、
>    `apply_scroll`、设置页滚轮全部读它们）；改完**立即生效**（下一次滚动就用新
>    步长；光标按新间隔**重装**定时器 —— 先 `None` 再 `Timer::every`，否则旧
>    定时器的 `Drop` 会把刚装的那个 `KillTimer` 掉）。
> 2. 首帧前读一次 `settings.txt`（`app::startup_prefs`）：滚轮/闪烁要第一格就按
>    用户设置走。读取有 **64 KiB 上限**（`settings::MAX_BYTES`），超限按「没有
>    设置」处理 —— 启动不被一行手滑写坏的垃圾文件拖住。
> 3. 设置页这两项从「内置常量」变成可编辑（来源显示 设置文件 / 默认值），
>    `←→` 改值即时写盘；schema 新增两项（含范围校验）。
>
> **验证**：`cargo test -p projectdocs-shell`（1085 passed / 1 ignored）——
> schema `int_or` 的缺失/越界/未知键回落、页面编辑与显示格式、app 级
> 「改设置 → 滚一格真的走 4 行 → 把设置改小步长立刻跟着变」、光标间隔写盘与字段更新；
> `cargo test -p projectdocs-conformance` 10 passed。
>
> ### 新增（设置页 P2：页面内编辑 5 项，即时原子写回）
>
> P1 只能看。P2 起设置页能改 5 个已接线的键：`theme` / `wrap`（立即生效）、
> `indent.style` / `indent.width`（下次打开）、`convert_limit_mb`（下次保存）。
>
> **改动**：
> 1. 焦点从一个「搜索 / 列表」两态扩成三个控件：**搜索框 → 分类列 → 列表**（`Tab`
>    正向、`Shift+Tab` 反向循环）。左右键的含义随焦点走：分类列切分类、列表改值、
>    搜索框吞掉。列表里 `Enter` = 下一个值、`Backspace` = 恢复默认。
> 2. 一次修改分三步：**先按 schema 校验 → 原子写回 `settings.txt` → 成功后才更新
>    页面与运行时**。写盘失败时页面保持原值（与磁盘一致）、运行时状态不变，状态栏
>    说明「设置没有保存：…」—— 不静默失败，也不让屏幕显示一个没保存的值。
> 3. `theme` / `wrap` 立即生效（主题整窗重绘 + 状态栏主题简称；软换行重排当前文档
>    并记住偏好），`indent.*` 与 `convert_limit_mb` 按 schema 声明的时机
>    （下次打开 / 下次保存）—— 页面底部显示「立即 / 下次打开 / 下次保存」。
> 4. 不可改的项（环境变量优先 / 内置常量 / 未接线）在说明行给出**原因**；
>    `Backspace` 恢复默认 = **把键从文件里删掉**（不是写一个与默认相同的值）。
> 5. 写通道 `settings_store::Store`：内存底稿（保留注释与未知键）+ 原子写回；
>    失败时内存回滚。
>
> **验证**：`cargo test -p projectdocs-shell`（1079 passed / 1 ignored）——
> `settings_page` 31 条（含焦点循环 / 改值意图 / 端点夹紧 / 环境变量拒绝编辑 /
> 恢复默认意图 / 显示格式）、`settings_store` 6 条（含失败回滚）、`settings_schema`
> 13 条、app 级 4 条（改主题写盘并立即生效 / 恢复默认删键 / 写盘失败保持原值并提示 /
> 改软换行写盘并重排当前文档）；`cargo test -p projectdocs-conformance` 10 passed。

> ### 新增（设置项 schema：类型 / 范围 / 应用时机）
>
> P2 要让用户**改**设置，于是「什么值算合法」必须是一份可执行的判据：
> `convert_limit_mb=0` 如果被写进设置文件，下一次保存会静默拒绝转码
> （`get_u64` 把 0 当成「没设置」）。这一步先落 schema，编辑 UI 在下一步接。
>
> **改动**：
> 1. 新增 `crates/shell/src/settings_schema.rs`：`Kind`（开关 / 整数区间 / 枚举 /
>    文本上限）、`Apply`（立即 / 下次打开 / 下次保存 / 需重启）、`Spec`、
>    `Value`、`Invalid`，以及 `parse` / `read` / `write` / `next` / `prev` / `is_default`。
> 2. **只收已接线的 5 个键**：`theme` / `wrap`（立即）、`indent.style` /
>    `indent.width`（下次打开）、`convert_limit_mb`（下次保存）。计划里其余项留在
>    设置页展示表里标「未接线」—— 提前声明一堆「能改但没用」的键比不声明更糟。
> 3. **非法值不落盘**（`write` 先校验再写内存）；`read` 对「写了但非法」返回
>    `Err` 而不是悄悄回落默认 —— 页面要能把那一行标红，而「没写」才该用默认值。
>    枚举大小写不敏感，但**存的是规范拼写**（`Dark` → `dark`）。
>
> **验证**：`cargo test -p projectdocs-shell settings_schema::`（13 passed：默认值
> 可解析、布尔/整数/枚举/文本的接受与拒绝、next/prev 的循环与夹紧、读写 roundtrip、
> 非法值不动 `Settings`、错误文案带键名与范围、应用时机逐键核对）。

> ### 新增（设置文件原子写回）
>
> P2「改完即时保存」的前置：在此之前 `settings.rs` 只有 `parse` / `render`，
> 程序**从未**创建过 `settings.txt` 的目录、也没有原子替换。这一步补齐写通道，
> 先不接 UI（设置页仍只读）。
>
> **改动**：
> 1. `settings::path()` 成为设置文件的**唯一**路径定义；`save_format::settings_path`
>    改为转手 —— 两处各拼一次路径，迟早出现「保存写 A、读取读 B」而没人发现。
> 2. `settings::load()` 读并解析；不存在 / 读不到 → `None`。
> 3. `Settings::save_to` / `save`：临时文件（同目录、同主名 + `.pdcset.<pid>`）+
>    `projectdocs_core::save::sys::replace_file`（`ReplaceFileW` / `MoveFileExW`）——
>    复用保存文档那条已验证的纪律，不写第二份。失败时删临时文件、**旧文件原样保留**。
>
> **验证**：`cargo test -p projectdocs-shell settings::`（7 passed，新增 4 条：
> roundtrip 保留注释与未知键且不留临时文件 / 自动建父目录 / 替换目标是目录时失败
> 且不动旧文件 / 临时文件命名同目录且带 pid）。

> ### 新增（设置页 P1：只读页与 `Ctrl+,`）
>
> 以前想知道「这一项现在到底谁说了算」只能去翻 `settings.txt` 和文档。现在 `Ctrl+,`
> 打开一个自绘的模态设置页：左边「全部 + 9 个分类」，右边每项三列
> （**键 / 当前值 / 来源**），顶部搜索按「键名 / 值 / 说明 / 分类名」过滤并带分类匹配数，
> 底部说明行给出选中项的「它影响什么」与默认值。
>
> **改动**：
> 1. `Ctrl+,` 打开/关闭页面（`Ctrl+,` 再按一次也关）；`Esc` 关闭；`↑↓` / `PgUp`
>    `PgDn` / `Home` `End` / `←→` 切分类、`Tab` 在搜索框与列表之间换焦点、
>    `Backspace` 删查询字符、点击分类/行与滚轮也生效。
> 2. 页面是**真模态**：开着时字符走 `CharRoute::Settings`（只进搜索词）、
>    `key_ops` 只认页面自己的键、点击与滚轮在 `apply_click` / `WM_MOUSEWHEEL`
>    第一时间被拦下、`F10`/`Alt+助记` 不再弹菜单 —— 一个字都不会漏进正文。
> 3. **只读快照**：`settings.txt` 与 `PDC_*` 只在按 `Ctrl+,` 之后读一次
>    （P1 时启动路径仍零读取；**P2 起首帧前会读一次小文件**，见上面「滚轮行数 /
>    光标闪烁」那一条）；P1 **不写盘**。来源用枚举表示：
>    环境变量 / 设置文件 / 默认值 / 当前会话 / 内置常量 / 未接线。
> 4. 「未接线」的项（自动保存、自动缩进、键位自定义、minimap、恢复会话……）如实
>    标注并显示当前固定行为，不把默认值伪装成可改 —— 由
>    `every_planned_item_is_honestly_marked` 钉住。
> 5. 页面盖住正文区但**不盖状态栏**，也**不盖顶部通道**（关窗确认面板 / 备份提示 /
>    `Ctrl+G` / 搜索条画在它之后）。
> 6. 数据模型 `settings_page`（`Item` / `Page` / `key_action` / `layout_in`，零 Win32 类型）
>    与 `settings::Origin`：来源从 `&'static str` 改成枚举，「环境变量 > 设置文件 >
>    默认值」这条优先级可以被单测**比较**，而不是比对字符串。
>
> **验证**：`cargo test -p projectdocs-shell`（1044 passed / 1 ignored）；
> `cargo test -p projectdocs-conformance`（10 passed）。新增测试：`settings_page` 23 条
> （收集 / 来源优先级 / 过滤 / 分类计数 / 滚动窗口 / 收键 / 布局与命中）、像素 3 条、
> app 级 6 条（打开快照 / 键盘吞噬与 `Esc` / 导航与滚轮 / 点击不动光标 /
> 压过其他浮层 / 显示值与保存上限同源）。

> ### 修复（搜索条里的 `Alt` 用了全局键盘状态）
>
> `key_ops` 的搜索条分支自己调用 `GetKeyState(VK_MENU)`，而不是用调用方传进来的
> `alt` —— 于是这个「纯函数」有一半在读全局键盘：单元测试控制不了真实 `Alt`，
> 在系统里 `Alt` 恰好按着的机器上 `Ctrl+W` 会被翻成 `Alt+W`（全词开关），
> `intercepting_modes_swallow_tab_and_sidebar_keys` 随机变红。
>
> **改动**：删掉那次重读，直接用参数 `alt`（`handle_key` 本来就用 `GetKeyState`
> 算好再传进来）。
>
> **验证**：该测试此前在本机稳定复现失败（`git stash` 掉的干净 HEAD 也失败），
> 修好后通过；`cargo test -p projectdocs-shell` 全绿。

> ### 变更（`--save-as` 统一成导出，一律不开窗口）
>
> 同一个参数以前有两种意思：带 `--encoding` / `--eol` 时是**导出**（不开窗口、不接管
> 文档），不带时反而**开窗口并按路径另存为**（接管文档）。脚本很容易踩到。
>
> **改动**：
> 1. `--save-as` 一律走无窗口导出（[`export_to`]）；没有转换要求时用新的
>    `save_convert::export_verbatim` —— 逐字节照抄文档字节，**不做**解码/编码往返，
>    于是非法 UTF-8 也原样保留（转码档会替换成 U+FFFD，那是它的约定）。
> 2. `export_converted` 与 `export_verbatim` 共用同一份流式写出实现（临时文件 + 原子
>    替换 + 取消 + 进度）。
> 3. 删掉 `app::request_save_as_to` 与 `app::await_save`（窗口里那条「按命令行路径
>    另存」的路径不再存在）；`--save-as` 但没给输入文件 → 参数错误并退出 1。
> 4. `--help` 与 `args` 文档同步；窗口里的「另存为」仍是 `Ctrl+Shift+S`。
>
> **验证**：新增 `verbatim_export_copies_bytes_and_does_not_adopt_the_document`
> （字节原样 / 文档不换路径 / 原文件不动，含非法 UTF-8）；
> `cargo test -p projectdocs-shell` **1012 passed / 0 failed**。

> ### 新增（悬停禁用菜单项时说明原因）
>
> 菜单里的禁用项只是一片灰，用户只能猜「为什么不能点」。Windows 菜单的惯例是把
> 说明放进状态栏，这里照做。
>
> **改动**：
> 1. `commands::disabled_reason(command, ctx)` —— 与 `enabled` 逐条同源的「为什么
>    不可用」，可用时返回 `None`。
> 2. `note_chrome_hover` 在悬停行变化时算出提示，写进 `AppState::menu_hint`；
>    离开弹出层或关菜单即清空。
> 3. `update_status_position` 把 `menu_hint` 放进描述段（优先级高于保存状态 ——
>    用户此刻正指着那一项）。
>
> **踩坑记录**：第一版在 `with_cell` 闭包里调了 `tab_list_rows_from_state`（它自己
> 也 `with_cell`），那把锁不可重入，`cargo test` 直接挂死十几分钟；第二版同理在
> `update_status_position` 里再调 `with_cell`。两处都改成直接读已锁定的 `s`。
>
> **验证**：`every_disabled_command_has_a_reason`（全表交叉断言）、
> `hovering_a_disabled_menu_row_sets_the_status_hint`（悬停置位/离开清空，兼守
> 重入死锁）；`cargo test -p projectdocs-shell` **1011 passed / 0 failed**。

> ### 新增（设置值来源模型）
>
> 设置页 P1 需要显示“当前值来自哪里”。新增
> `settings::resolve_convert_limit(env, file)`，返回 `{ value, source }`
> （环境变量 / 设置文件 / 默认值）；`save_format::limit_mb` 改用它。
>
> **验证**：`limit_precedence_is_env_then_file_then_default`；
> `cargo test -p projectdocs-shell` **1009 passed / 0 failed**。

> ### 接入（转换上限走统一设置模型）
>
> `convert_limit_mb` 之前由 `save_format::parse_limit` 单独解析；现在改用
> `settings::Settings`，为设置页面 P1 打好单一入口。
>
> **验证**：`cargo test -p projectdocs-shell save_format::tests::settings_file_parses_limit`；
> `cargo build --release` 零警告。

> ### 新增（设置文件模型 P1）
>
> 设置页面尚未实现；先落地 `settings.txt` 的解析/写回模型：`key=value`、`#` 注释、
> 未知键保留、非法数字回落 `None`。
>
> **改动**：新增 `settings::Settings`（`parse` / `get_u64` / `set` / `render`）与
> 两条单测；不接 UI、不改现有 `convert_limit_mb` 的读取路径。
>
> **验证**：`cargo test -p projectdocs-shell settings::tests`（2 passed）。

> ### 新增（转码前台进度条，可暂停/取消）
>
> 转码同步执行时窗口没有任何反馈，用户不知道还要多久，也无法中途停止。
>
> **改动**：
> 1. `ConvertUi` + `AppState::convert`；`Frame::convert` 在正文中间画进度框、
>    进度条与提示（空格暂停 / Esc 取消）。
> 2. `save_converted` 的进度回调更新百分比、`repaint_now`；按 `GetAsyncKeyState`
>    检测空格/Esc，暂停时在回调内等待，取消置 `CancelFlag`。
> 3. 转换结束（成功/失败/取消）清掉进度框并重绘。
>
> **边界**：转换仍在前台线程；暂停/取消支持键盘（空格/Esc）与**点击进度框左半
> （暂停/继续）/右半（取消）**，没有独立的按钮控件。
>
> **验证**：`save_with_conversion_writes_utf16_and_eol` 断言结束后 `convert` 为空；
> `convert_progress_overlay_paints` 断言覆盖层像素；
> `cargo test -p projectdocs-shell` **1006 passed / 0 failed**。

> ### 修复（菜单命令在鼠标按下时就执行）
>
> `WM_LBUTTONDOWN` 直接把菜单项命令投进邮箱；用户按下后拖走也会执行，和 Windows
> 菜单的标准语义不一致。
>
> **改动**：`MenuState::pressed` 记住按下的 `(菜单, 行)`；按下只记录，`WM_LBUTTONUP`
> 在同一行才执行，抬起在别处则丢弃。
>
> **验证**：`menu_command_waits_for_release`（合成弹出层几何：按下只记录、
> 抬起在别处不执行）；`cargo test -p projectdocs-shell` **1006 passed / 0 failed**。

> ### 新增（切回窗口刷新文件树）
>
> 文件树在首次打开后从不重读；外部新建/删除文件后，用户切回窗口仍看到旧目录。
>
> **改动**：`WM_ACTIVATE` 激活且树开着时投 `RefreshTreeFromDisk`；重建根树、
> 清滚动/选中并整窗重绘。展开状态会重置（明确的一次刷新，不做增量监听）。
>
> **验证**：`cargo test -p projectdocs-shell` **1003 passed / 0 failed**。

> ### 新增（文件树选中态）
>
> 文件树点击后没有可见的选中行，用户不知道当前看着哪一项。
>
> **改动**：`TreePanel::selected` + `AppState::tree_selected`；`tree_click` 记下
> 点击行，绘制时用 `current_bg` 填选中行。
>
> **验证**：`cargo test -p projectdocs-shell` **1003 passed / 0 failed**。

> ### 新增（转换上限可在设置文件里调整）
>
> 上限此前只能靠 `PDC_CONVERT_LIMIT_MB`。现在也读
> `%LOCALAPPDATA%\ProjectDocs\settings.txt` 的 `convert_limit_mb=…`（`#` 注释），
> 环境变量仍优先；取不到时默认 1024 MB。
>
> **验证**：新增 `settings_file_parses_limit`；
> `cargo test -p projectdocs-shell` **1003 passed / 0 failed**。

> ### 新增（Esc 关闭文件树）
>
> 文件树开着时 `Esc` 会落到「取消保存 / 多光标」；没有关闭侧栏的键盘路径。
>
> **改动**：`key_ops` 在无 Ctrl/Alt 的 `Esc` 且树开着时返回 `ToggleSidebar`；
> 纯函数 `escape_closes_tree` 可单测。
>
> **验证**：新增 `escape_closes_tree_sidebar`；
> `cargo test -p projectdocs-shell` **1002 passed / 0 failed**。

> ### 修复（另存为不应用所选保存格式）
>
> `Ctrl+Shift+S` 成功后走 `settle_save_as`，但没有像 `Ctrl+S` 那样调用
> `save_converted`；用户选了 UTF-16 后另存为，目标仍是源编码。
>
> **改动**：`poll_save` 的另存为成功分支在 `settle_save_as` 之后、且
> `edited_during == false` 时，按 `Buffer::save_format` 再跑一次
> `save_converted`（与 Ctrl+S 同一条转码路径）。
>
> **验证**：新增 `save_as_applies_selected_format`（另存为后目标是 UTF-16 LE
> 且带 BOM）；`cargo test -p projectdocs-shell` **1001 passed / 0 failed**。

> ### 新增（状态栏菜单：保存格式与语言覆盖）
>
> E16 剩余部分：状态栏编码 / EOL / 语言段可点，保存时可转码 / 转换行尾。
>
> **改动**：
> 1. `save_format::SaveFormat`（目标编码 + EOL）存到 `Buffer`；命令面板新增 8 条
>    「保存编码 / 保存换行 / 跟随源文件」命令。
> 2. 状态栏编码 / EOL 段打开命令面板并预填「保存格式」；语言段打开完整
>    `Lang::all()` 列表，选中后改 `Buffer.lang`、清高亮引擎并重建（`LangSource::Manual`）。
> 3. `Ctrl+S` 在选了保存格式时走 `save_convert::export_converted`（流式、原子替换），
>    成功后 `adopt_saved_file` 接管新内容；目标只允许 Unicode 超集，上限默认 1 GiB
>    （`PDC_CONVERT_LIMIT_MB`）。
> 4. `Lang::all()` / `Source::Manual` 公开；`FrameStats` 状态栏分段作为命中几何。
>
> **边界**：转换是按键路径上的**同步**调用（沿用 `export_converted` 的现有接口）；
> 超大文件在转换期间窗口不处理消息。上限可在设置里调低。
>
> **验证**：新增 `save_with_conversion_writes_utf16_and_eol`、
> `status_encoding_and_language_segments_open_pickers`；
> `cargo test -p projectdocs-shell` **1000 passed / 0 failed**。

> ### 新增（状态栏「行 N」段可点）
>
> 状态栏只是一行文字，`行 12, 列 3` 不能点；用户要跳转只能记住 `Ctrl+G`。
>
> **改动**：`FrameStats::status_segments` 在绘制时按 `" · "` 切段并测量 x 范围
> （状态栏字体下的真实宽度）；`AppState::status_segments` 保存几何；
> `apply_click` 命中 `行 ` 段时打开 `Ctrl+G` 输入条。
>
> **边界**：编码 / 换行 / 语言段还没有对应的切换后端，本轮只做「转到行」；
> README 已如实标注。
>
> **验证**：新增 `status_position_segment_opens_goto`；
> `cargo test -p projectdocs-shell` **996 passed / 0 failed**。

> ### 新增（搜索条可点按钮）
>
> 搜索条只有一行文字提示，`×` / `Aa` / 全词 / 上一处 / 下一处只能靠键盘。
>
> **改动**：
> 1. `view::SearchButton` + `Frame::search_buttons`；`draw_frame` 在输入条右缘画
>    五个按钮（`prompt_edge` 底、居中文字）。
> 2. 纯函数 `search_button_layout` 从右缘向左排 `× / W / Aa / ↓ / ↑`；
>    `AppState::search_buttons` 保存上一帧几何。
> 3. `apply_click` 先命中按钮再吞整条；按钮走与 Alt+C / Alt+W / Enter / Esc
>    同一个 `search_action`。
>
> **验证**：新增 `search_bar_buttons_have_hit_rects`、
> `search_bar_button_click_toggles_case`；`cargo test -p projectdocs-shell`
> **995 passed / 0 failed**。

> ### 文档对账（如实列出剩余交互缺口）
>
> README 的「现在不能干什么」补上 E15–E18 里尚未做的部分：搜索条按钮鼠标操作、
> 状态栏分段菜单、文件树自动刷新/Esc/选中态、菜单悬停 tooltip。避免把「键位可用」
> 写成「鼠标也可用」。
>
> **验证**：`cargo test -p projectdocs-conformance` 10/10。

> ### 修复（双击目录展开又立刻收起）
>
> `WM_LBUTTONDOWN` 对双击的第一击和第二击各投一次 `ClickAt`，`tree_click` 两次都
> `toggle`：目录展开后立刻收起，用户看到「双击没反应」。
>
> **改动**：树行只在 `clicks == 1` 时 toggle；双击第二次是 no-op（文件双击仍由
> 第一次单击打开）。
>
> **验证**：新增 `tree_double_click_toggles_once`；
> `cargo test -p projectdocs-shell` **993 passed / 0 failed**。

> ### 文档对账（`--help` 补新键位）
>
> `--help` 的键位表还停在 D/E 批之前：没有 `Ctrl+N` / `Ctrl+O` /
> `Ctrl+Shift+P`，也没写 `Shift+滚轮` 与拖文件打开。
>
> **改动**：补齐上述键位/鼠标说明。
>
> **验证**：`cargo test -p projectdocs-conformance` 10/10；`cargo test
> --workspace` 全绿。

> ### 修复（Alt 之后裸助记字母不打开菜单）
>
> Windows 的标准两段式助记键是「先按 Alt 让菜单栏获得焦点，再按裸 `F`/`E`」。
> 之前只有按住 `Alt` 的组合才被识别，菜单栏有焦点时裸字母被当成普通按键。
>
> **改动**：`menu_key_event` 在 `Focus::MenuBar` 且无修饰键时也用
> `mnemonic_for_vk` 打开对应弹出菜单。
>
> **验证**：新增 `menu_mnemonic_works_after_alt`（Alt 后按 `F` 打开文件菜单）；
> `cargo test -p projectdocs-shell` **992 passed / 0 failed**。

> ### 回归护栏（结果列表内容不变时不再刷新）
>
> 审查担心 `poll_results` 每处理一条消息都重排/读盘。现有实现已经比较
> `rows.len()` 与 `List::state`，没变就直接返回；此前没有测试钉住这个行为。
>
> **改动**：无行为改动；新增回归断言，防止以后把「每次轮询都 refresh」加回来。
>
> **验证**：新增 `results_poll_does_not_refresh_when_unchanged`
> （第一次建立镜像返回 true，第二次返回 false）；`cargo test -p
> projectdocs-shell` **991 passed / 0 failed**。

> ### 修复（项目搜索按磁盘旧字节取查询词）
>
> `selected_text_one_line` 用选区偏移直接 `read_span_from_disk`。文档改过但没保存
> 时，磁盘上还是旧内容：用户选中刚打的 `bar` 按 `Ctrl+Shift+F`，搜的却是磁盘上的
> `foo`（或搜到另一段文本）。
>
> **改动**：改为 `Document::read_range` 从**内存文档**取同一区间；`&WindowRun`
> 改成 `&mut WindowRun`（`read_range` 需要索引缓存）；删除 `read_span_from_disk`。
>
> **验证**：新增 `project_search_query_comes_from_document_memory`
> （磁盘 `foo`、内存改成 `bar`，查询词必须是 `bar`）；`cargo test -p
> projectdocs-shell` **990 passed / 0 failed**。

> ### 修复（快速打开候选数慢一次；第二次 Ctrl+P 丢输入）
>
> `Overlay::prune` 在拼完标题之后才调用，标题里的「N 个候选」永远是**上一次**
> 查询的数字；第二次 `Ctrl+P` 先关再重开，已输入查询串被清空并重扫。
>
> **改动**：
> 1. `prune(q.rows.len())` 移到 `title()` 之前 —— 本次候选数进本次标题。
> 2. `open_quick_open` 在浮层已开着时直接返回（no-op），不丢查询、不重扫。
>
> **验证**：新增 `second_ctrl_p_keeps_quick_query`（输入 `a` 后再按 Ctrl+P，
> 查询仍是 `a`）；`cargo test -p projectdocs-shell` **989 passed / 0 failed**。

> ### 修复（非 Markdown 文档能打开空大纲/空预览）
>
> 菜单里「大纲/预览」在非 Markdown 上是禁用态，但 `Ctrl+Shift+O` / `Ctrl+Shift+V`
> 仍然执行并打开一个空侧栏 —— 菜单、键位、实际行为三处不一致。
>
> **改动**：`open_outline` / `open_preview` 先判 `active_is_markdown`；不满足时
> 不打开侧栏，状态栏说明「只对 Markdown 文档可用」。
>
> **验证**：新增 `non_markdown_commands_match_keys`；
> `cargo test -p projectdocs-shell` **988 passed / 0 failed**。

> ### 修复（同一文件不同拼写会开两个标签）
>
> `Documents::position_of` 只做字面路径相等；命令行 `a.txt` 与文件树给的
> `F:\...\A.TXT`、或带 `..` 的相对路径会被当成两个文件，各开一个标签，保存时
> 以最后写的为准。
>
> **改动**：先按字面比较（零 IO）；不匹配时 `canonicalize` 两边再比；Windows
> 上再兜底大小写不敏感比较。只在字面失败的少数路径付一次文件系统调用。
>
> **验证**：新增 `same_file_different_case_reuses_buffer`；
> `cargo test -p projectdocs-shell` **987 passed / 0 failed**。

> ### 修复（启动文件/另存路径不进最近文件）
>
> 只有 `open_into_window`（命令行第二个文件之后、文件树、快速打开、Ctrl+O）会
> 记最近文件；**启动时第一个文件**和**另存为的新路径**都不记，`Ctrl+P` 的空查询
> 最近列表里永远缺它们。
>
> **改动**：
> 1. `WindowRun::recent_store` 测试注入目录；`record_recent_file` 优先用它。
> 2. `run_window` 不再记录；主循环在 **T3 打点之后** 调 `record_startup_recent`
>    补写启动文件（它要读写磁盘，放进启动路径会把 T3 从 ~65 ms 拉到 167 ms）。
> 3. `settle_save_as` 记录新路径。
>
> **验证**：新增 `save_as_records_the_new_path_as_recent`；
> `cargo test -p projectdocs-shell` **986 passed / 0 failed**。

> ### 新增（光标闪烁）
>
> 光标是一条永远静止的 2 px 竖线，看不出「焦点在这里、正在等你输入」。
>
> **改动**：
> 1. `WindowRun::caret_timer`（`SetTimer` id 2，530 ms）；`WM_TIMER` 只置
>    `CARET_TICK` 原子，主线程 `take_caret_tick` 后 `blink_caret` 切换相位。
> 2. `AppState::caret_on` + `Frame::caret_on`；`draw_frame` 在相位为灭时不画主/
>    额外光标（当前行竖线保留）。
> 3. 每个 `run_op` 开头把相位重置为亮，打字/移动后光标立刻可见。
>
> **验证**：新增 `caret_blink_timer_toggles`（亮→灭→亮、`run_op` 重置）；
> `cargo test -p projectdocs-shell` **985 passed / 0 failed**。

> ### 修复（状态提示永不消失）
>
> 「已保存」「正在保存…」等提示一旦写进状态栏就永久留在那里；切标签/继续编辑
> 之后仍显示上一条，用户无法判断当前状态。
>
> **改动**：`AppState::status_deadline`；`set_save_status(Some(..))` 每次重新计时
> 5 秒，`None` 清掉；新增 `poll_status` 在主线程消息间隙检查到期，清提示并重绘
> 状态栏。
>
> **验证**：新增 `transient_status_expires`（deadline 设为现在 → 下一轮清空）；
> `cargo test -p projectdocs-shell` **984 passed / 0 failed**。

> ### 修复（取消等长保存仍说「文件未改动」）
>
> 等长档是**原位写**：用户在写入过程中按 `Esc`，已经写下去的字节不会回滚，
> 但状态栏固定显示「保存已取消（文件未改动）」—— 与事实不符。
>
> **改动**：`cancelled_text` 改为「已开始的写入可能只写了一部分，请重新保存」；
> 全量档有临时文件兜底，同一句也成立。
>
> **验证**：更新 `failed_and_cancelled_text_are_different_and_readable`
> （必须含「只写了一部分」「重新保存」）；`cargo test -p projectdocs-shell`
> **983 passed / 0 failed**。

> ### 修复（另存为对话框不跟随当前目录/扩展名）
>
> `GetSaveFileNameW` 没设 `lpstrInitialDir` / `lpstrDefExt`：用户在 `F:\work`
> 的文件上按另存为，对话框却从系统「上次位置」开始；输入无扩展名的名字也不会
> 按当前文件类型补全。
>
> **改动**：纯函数 `initial_dir(current)` / `default_ext(current)`；
> `OPENFILENAMEW` 写入 `lpstrInitialDir` 与 `lpstrDefExt`（字符串与结构同寿）。
>
> **验证**：新增 `dialog_defaults_to_current_dir_and_extension`；
> `cargo test -p projectdocs-shell` **983 passed / 0 failed**。

> ### 新增（Win11 贴靠布局）
>
> 自绘标题栏的最大化按钮一直返回 `HTCLIENT`，Win11 不会在悬停时弹出贴靠布局。
>
> **改动**：`nchittest` 命中 `Hit::WindowButton(1)` 时返回 `HTMAXBUTTON`；
> 其余窗口控件仍是 `HTCLIENT`（点击路径不变）。纯函数 `is_max_button_hit` 可单测。
>
> **验证**：新增 `max_button_hit_is_htmaxbutton`；
> `cargo test -p projectdocs-shell` **982 passed / 0 failed**。

> ### 新增（拖文件进窗口打开）
>
> 窗口没有登记 `DragAcceptFiles`，用户把文件从资源管理器拖进来没有任何反应。
>
> **改动**：
> 1. 平台层 `accept_dropped_files` / `dropped_files`（`DragQueryFileW` +
>    `DragFinish`），新增 `Win32_UI_Shell` feature。
> 2. `CreateWindow` 之后登记；`WM_DROPFILES` 取出路径后投
>    `ScrollOp::OpenPaths`，主线程逐个走 `open_into_window`（与 Ctrl+O 同一条）。
> 3. `ScrollOp` 去掉 `Copy`（`OpenPaths` 带 `Vec<PathBuf>`），邮箱合并处改用
>    `clone`；行为不变。
>
> **验证**：新增 `dropped_paths_open_as_tabs`（拖入一个路径 → 新标签并切过去）；
> `cargo test -p projectdocs-shell` **981 passed / 0 failed**。

> ### 新增（正文 I-beam 光标）
>
> 整个客户区都是系统箭头光标，正文里没有“可以点/可以选”的反馈。
>
> **改动**：`WM_SETCURSOR` 在 `HTCLIENT` 且 y 落在正文区（`chrome_body_top` 到
> 状态栏上缘）时 `SetCursor(IDC_IBEAM)`；标题栏/状态栏/滚动条仍交回
> `DefWindowProcW`。`cursor_is_ibeam` 是纯函数，可单测。
>
> **验证**：新增 `ibeam_cursor_covers_body_only`；
> `cargo test -p projectdocs-shell` **980 passed / 0 failed**。

> ### 新增（记住窗口位置与尺寸）
>
> 每次启动窗口都回到系统默认位置；用户把窗口挪到副屏、调好大小后，下次全部丢失。
>
> **改动**：
> 1. `geometry_text` / `parse_geometry`（`x y w h`，小于 360×200 的旧值丢弃）。
> 2. 退出时 `save_window_geometry` 写 `%LOCALAPPDATA%\ProjectDocs\window.txt`。
> 3. `CreateWindow` 之后、`ShowWindow` 之前 `restore_window_geometry`
>    （`SetWindowPos` 不激活、不改 Z 序），避免启动时窗口跳一下。
>
> **验证**：新增 `window_geometry_round_trips_and_rejects_tiny`；
> `cargo test -p projectdocs-shell` **979 passed / 0 failed**。

> ### 新增（强制最小窗口 360×200）
>
> SPEC 写了最小 360×200 逻辑像素，但 `WM_GETMINMAXINFO` 从未处理，窗口可被拖到
> 小于一屏、面板/正文布局退化。
>
> **改动**：`WM_GETMINMAXINFO` 写入 `ptMinTrackSize = 360×200 × dpi_scale`；
> 纯函数 `minimum_window_size(scale)` 可单测。
>
> **验证**：新增 `minimum_window_size_scales_with_dpi`（1×/1.5×/2×）；
> `cargo test -p projectdocs-shell` **978 passed / 0 failed**。

> ### 修复（重载后光标/选区回到文件开头）
>
> `reload_active` 只保留 `viewport.top_line`，新缓冲的编辑器从偏移 0 开始；
> 用户看着第 500 行第 30 列重载后，光标跳回文件开头。
>
> **改动**：重载前取主/额外光标，`replace_active` 后按新文档长度 `clamp` 并
> `set_carets`；偏移未变时选区逐字节保留。
>
> **验证**：新增 `reload_keeps_caret_and_selection`（选区 2..5，重载后仍是
> 2..5）；`cargo test -p projectdocs-shell` **977 passed / 0 failed**。

> ### 修复（保存成功后标签脏点还在）
>
> `poll_save` 成功收口时调了 `refresh_title`，但没调 `refresh_tabs`。标题栏的
> `*` 去掉了，标签上的 `●` 要等下一次编辑/切标签才消失。
>
> **改动**：保存成功分支补 `refresh_tabs(run)`；`edited_during` 时仍保持脏点。
>
> **验证**：新增 `tab_dirty_marker_clears_after_save`（真实后台保存 → 脏点清掉）；
> `cargo test -p projectdocs-shell` **976 passed / 0 failed**。

> ### 修复（关后台标签会切视图；保存并关标签要按两次）
>
> `request_close_tab_at` 对非活动标签一律先 `activate_document`，即使那个标签
> 是干净的；选「保存」关标签时只起保存、不自动关，要求用户再按一次 `Ctrl+W`。
>
> **改动**：
> 1. 干净且没在保存的后台标签直接 `close_tab_now`，不切换活动文档。
> 2. `close_tab_after_save` 记录要关的路径；`then_maybe_quit` 在保存成功且期间
>    无新输入时按路径找到标签并关闭；失败/取消/edited_during 清掉待关。
>
> **验证**：新增 `close_background_tab_keeps_active`、
> `save_then_close_tab_completes_after_save`；`cargo test -p
> projectdocs-shell` **975 passed / 0 failed**。

> ### 新增（自绘水平滚动条 / 长行可达）
>
> 长行在 wrap 关闭时右侧永远看不到；README 的「滚动条」只说到了垂直方向。
>
> **改动**：
> 1. `scrollbar::horizontal_layout` / `column_at_x`：正文底部 10 px 轨道、
>    最小 thumb 宽度、拖动映射；与 `wrap` 互斥（wrap 开着时总列数按 0 处理）。
> 2. `Frame::x_offset/scroll_columns/visible_columns`；正文文字、选区、光标
>    都按 `x_offset` 左移，`FrameStats::hscrollbar` 记录几何。
> 3. `AppState::x_offset/hscrollbar_last/hscrollbar_drag`；点击/拖动底部条改变
>    偏移；`Shift+滚轮` 水平滚动。
> 4. 命中测试把 `x_offset` 加回 `lx`，点击可见列映射到正确文档列。
>
> **验证**：新增 `horizontal_thumb_moves_and_maps_back`、
> `horizontal_scrollbar_paints_when_line_is_wider_than_viewport`；
> `cargo test -p projectdocs-shell` **973 passed / 0 failed**。

> ### 新增（自绘垂直滚动条）
>
> README 曾宣称有滚动条，实际只有滚轮/键盘；没有可视的滚动位置，也不能拖。
>
> **改动**：
> 1. 新增 `scrollbar` 模块（纯几何）：右缘 14 px 轨道、最小 20 px thumb、
>    `line_at_y` 拖动映射，带 3 条单测。
> 2. `Frame::scroll_total` + `FrameStats::scrollbar`；`draw_frame` 在正文右缘画
>    轨道/thumb（`gutter_bg` / `current_edge`）。
> 3. `AppState::scrollbar_last/total_lines/scrollbar_drag`；`apply_click` 先判
>    轨道/thumb，拖动时 `ToLine` 映射；`WM_LBUTTONUP` 结束拖动。
>
> **验证**：新增 `scrollbar` 3 条几何测试 + `vertical_scrollbar_paints_track_and_thumb`
> 像素测试；`cargo test -p projectdocs-shell` **971 passed / 0 failed**。

> ### 新增（最小命令面板 Ctrl+Shift+P）
>
> NFR-3.2 要求可搜索的命令入口；此前只能从菜单点。
>
> **改动**：
> 1. `PaletteState`：查询串 + 过滤后的 `Command` + 选中项；按 label/accel 过滤。
> 2. `Ctrl+Shift+P` → `OpenPalette`；面板复用快速打开的 `QuickPanel` 绘制与顶部
>    通道几何（`AppState::palette_open` 区分两者）。
> 3. 字符 / Backspace / ↑↓ / Enter / Esc 走独立 `ScrollOp`；Enter 执行
>    `dispatch_command`，因此与菜单/快捷键是同一条动作路径。
> 4. 面板开着时点击只吞掉（键盘 Enter 才是执行）。
>
> **验证**：新增 `ctrl_shift_p_opens_the_command_palette`（快捷键、命令数、
> 中文标签过滤、打开/关闭状态与 `QuickPanel` 镜像）；`cargo test -p
> projectdocs-shell` **967 passed / 0 failed**。

> ### 新增（新建临时无标题文档 / Ctrl+N）
>
> 没有「新建」入口；只能打开已有文件。
>
> **改动**：
> 1. `Command::New`（菜单 File 首项、`Ctrl+N`）与 `ScrollOp::NewFile`。
> 2. `new_untitled` 在临时目录（不可写时回退到当前文档目录）建一个空文件，
>    走 `open_into_window` 追加标签并标 `Buffer::untitled`。
> 3. `Buffer::file_name()` 对无标题返回「无标题」；标题模板与状态栏同步；
>    `Ctrl+S` 对无标题改走「另存为」，不写临时路径。
>
> **验证**：新增 `new_document_is_untitled`（追加标签、文件名/标题/状态栏都是
> 「无标题」）；命令表/菜单/key 交叉断言通过；`cargo test -p projectdocs-shell`
> **966 passed / 0 failed**。

> ### 新增（File > Open / Ctrl+O）
>
> 菜单 File 里没有「打开」，`Ctrl+O` 也没有绑定；用户只能靠命令行/文件树/快速打开。
>
> **改动**：
> 1. `platform::open_file_dialog` 封装 `GetOpenFileNameW`（所有文件 / 文本过滤器，
>    文件必须存在）。
> 2. 新增 `Command::Open`（菜单 File 首项、`Ctrl+O`）与 `ScrollOp::OpenFile`；
>    对话框返回后复用 `open_into_window`（追加标签、切过去、记录最近文件）。
> 3. 关窗/确认面板开着时不弹对话框。
>
> **验证**：命令表 / 菜单 / `key_ops` 的交叉断言更新并通过（`Ctrl+O` →
> `OpenFile`，File 首项是 `Open`）；`cargo test -p projectdocs-shell`
> **965 passed / 0 failed**。系统对话框本身需真窗口手测。

> ### 新增（双击/三击后拖动按词/行扩选）
>
> 拖动分支硬编码 `Granularity::Char`，双击选中词后继续拖仍按字符扩，选区
> 一跳一跳地越过词边界。
>
> **改动**：`AppState::drag_granularity` 在 `WM_LBUTTONDOWN` 记录本次点击粒度
> （`granularity_for_clicks`：1=Char、2=Word、≥3=Line）；拖动分支按它扩选。
>
> **验证**：新增 `double_click_drag_uses_word_granularity`（1/2/3 次点击 →
> Char/Word/Line）；`cargo test -p projectdocs-shell` **965 passed / 0 failed**。

> ### 新增（拖选到正文边缘自动滚动）
>
> 拖选时光标移出正文上下边缘不会滚动，选区停在当前屏。
>
> **改动**：`WM_MOUSEMOVE`（左键按着）在正文顶/底 8 px 带内先投
> `Scroll(Lines(±1))` 再投 `ClickAt`；邮箱顺序保证先滚动、再在新视口里扩选。
>
> **验证**：新增 `drag_autoscroll_triggers_near_edges`（顶/底触发、中间不触发、
> 出窗口继续按方向滚）；`cargo test -p projectdocs-shell`
> **964 passed / 0 failed**。

> ### 新增（Shift+单击扩选）
>
> 鼠标点击消息只带 Alt/Ctrl，Shift+单击被当成普通单击：原选区被清掉，光标
> 落到点击处。
>
> **改动**：`ClickAt` 增加 `shift`；`WM_LBUTTONDOWN`/拖动都读 `VK_SHIFT`。
> `apply_click` 的 Shift 分支保留原 `anchor`、只把 `head` 放到点击处（清掉
> 多光标）。
>
> **验证**：新增 `shift_click_extends_selection`（光标 2，Shift+点第 4 列，
> 选区 anchor 仍是 2、head > 2）；`cargo test -p projectdocs-shell`
> **963 passed / 0 failed**。

> ### 新增（Alt+↑/↓ 移动当前行）
>
> `Alt+↑/↓` 原来落到普通方向键，只是移动光标。
>
> **改动**：新增 `EditKey::MoveLineUp/Down` 与 `Editor::move_line`：与相邻行
> 整行交换（含 EOL），光标跟着行走；最后一行没有 EOL 时保持 EOF 无空行。
> 多光标时暂不处理（返回 Unchanged）。
>
> **验证**：新增 `alt_up_down_moves_the_current_line`（`aa\nbb\ncc` 上移/下移、
> `aa\nbb`（无尾 EOL）上移后仍是 `bb\naa`）；`cargo test -p
> projectdocs-shell` **962 passed / 0 failed**。

> ### 新增（无选区 Ctrl+C/Ctrl+X 复制/剪切整行）
>
> `Ctrl+C` / `Ctrl+X` 只在有选区时工作；没有选区时 `copy_selection_to_clipboard`
> 返回 false，按键毫无反应。主流编辑器此时复制/剪切当前整行。
>
> **改动**：`current_line_range` 算整行（含行尾，最后一行到文件尾）；
> `copy_line_to_clipboard` / `cut_line_to_clipboard` 接在选区路径之后。
> 剪切是一个撤销单元，光标落到被删行行首。
>
> **验证**：新增 `current_line_range_covers_the_whole_line`
> （`aa\nbb\ncc`：0→(0,3)、3→(3,6)、6→(6,8)）；`cargo test -p
> projectdocs-shell` **961 passed / 0 failed**。

> ### 新增（F3 重复上次搜索、Ctrl+F 预填选区）
>
> 关闭搜索条后查询与选项全部丢掉：F3 没有绑定；再按 Ctrl+F 是空条，有选区也
> 不会预填。
>
> **改动**：
> 1. `WindowRun::last_search` 在 `close_search` 时保存 `Panel`（查询 + 选项）。
> 2. 新建会话时：有单行选区 → 用选区文本预填；否则沿用 `last_search`。
> 3. `F3` → `ScrollOp::RepeatSearch`：搜索条开着时等同「下一处」；关着时用上次
>    查询重开并跳一处；没有上次查询则状态栏提示。
>
> **验证**：新增 `ctrl_f_prefills_selection_and_f3_reopens_last_query`
> （选区 `alpha` → Ctrl+F 预填 → 关闭 → F3 重开仍是 `alpha`）；
> `cargo test -p projectdocs-shell` **960 passed / 0 failed**。

> ### 新增（smart Home）
>
> `Home` 原来一律到第 0 列。缩进后的代码按 Home 会先跳到行首空白，再按一次才到
> 文字 —— 与主流编辑器相反。
>
> **改动**：新增 `Motion::LineStartSmart`；`Home` 映射到它：先到首个非空白，
> 已在那儿再到第 0 列。`Shift+Home` 走同一逻辑（扩选到目标）。
>
> **验证**：新增 `smart_home_goes_to_first_non_blank_then_column_zero`
> （`"    foo"`：0→4、4→0、2→4；无缩进/空行不 panic）；`cargo test -p
> projectdocs-shell` **959 passed / 0 failed**。

> ### 新增（Ctrl+Backspace / Ctrl+Delete 按词删除）
>
> `key_ops` 的 Ctrl 组只列了方向键、Home/End、Z/Y 等；`Ctrl+Backspace` 与
> `Ctrl+Delete` 落进 `_ => {}` 被吞掉，按键没有任何反应。
>
> **改动**：新增 `EditKey::DeleteWordLeft/DeleteWordRight` 与
> `Editor::delete_word_left/right`；`delete_carets` 增加 `word` 标志，用
> `Motion::WordLeft/Right` 算删除区间。有选区时仍删选区。
>
> **验证**：新增 `ctrl_backspace_and_delete_remove_one_word`
> （`foo bar baz`：11 处 Ctrl+Backspace → `foo bar `；4 处 Ctrl+Delete →
> `foo  baz`）；`cargo test -p projectdocs-shell` **958 passed / 0 failed**。

> ### 新增（Ctrl+Shift+Z 重做）—— 与 Ctrl+Y 同义
>
> 旧表里 `Ctrl+Shift+Z` 落进 `Ctrl+Z` 的撤销分支，按重做键反而撤销一步。
>
> **改动**：`VK_Z && shift` → `Redo`；`Ctrl+Z` 仍是 `Undo`，`Ctrl+Y` 保留。
>
> **验证**：新增 `ctrl_shift_z_redoes`；`cargo test -p projectdocs-shell`
> **957 passed / 0 failed**。

> ### 修复（仅选区搜索的兜底/可见层仍搜全文）
>
> `goto_hit` 的第 2 层兜底用 `panel.pattern()`，`update_search_visible` 也是。
> 两者都没带 `Pattern::clamps`，于是「Alt+R 仅在选区」时，全文结果未到的兜底
> 会跳到选区外；状态栏的「本屏 N 处」也会把选区外算进去。
>
> **改动**：两处都先校验模式、再用 `ranged_pattern(&snapshot, doc_len)`；兜底
> 与可见层和全文层（`restart_search`）读同一个夹过范围的 Pattern。
>
> **验证**：新增 `only_selection_fallback_respects_clamps`（选区 0..4、光标在
> 第二处 5，兜底不得选中 7..10）；`cargo test -p projectdocs-shell`
> **956 passed / 0 failed**。

> ### 修复（Ctrl+H 升级替换条丢掉中文和「仅选区」）—— 原地升级
>
> `open_search` 在已有查找条时按 `Ctrl+H` 会 `Panel::new(true)` 重建，再把
> `find_bytes` **逐字节** `from_utf8(&[b])` 搬过去。CJK 是多字节 UTF-8，逐字节
> 解码全部失败，中文查询被清空；`only_selection` 等开关也没有复制。
>
> **改动**：`Panel::upgrade_to_replace` 原地把 `replace_mode` 置 true、焦点留在
> 查找字段，find/replace 与全部选项原样保留；`open_search` 改调它。
>
> **验证**：新增 `upgrade_preserves_non_ascii_query_and_options`（「中文」+ 大小写
> + 仅选区升级后全保留，幂等）；`cargo test -p projectdocs-shell`
> **955 passed / 0 failed**。

> ### 修复（替换当前后不跳下一处、提示被搜索进度冲掉）
>
> `replace_current` 成功后调 `restart_search`：清空 `hits/current`、重起后台
> 搜索，状态栏也从「已替换 1 处」变成「搜索中…」。用户按一次 Ctrl+Enter 后
> 既没有跳到下一处，也看不到替换反馈。
>
> **改动**：不重起全文搜索；从 `hits` 移除当前项，后面命中的偏移按
> `replacement.len - hit.len` 平移，`current` 指向下一处并 `goto_hit`；状态
> **最后**写（`goto_hit` 会刷新「第 n/m 处」）；再 `update_search_visible`
> 重算本屏数。
>
> **验证**：新增 `replace_current_advances_and_keeps_its_status`
> （`foo\nfoo\n` 替换两次 → `bar\nbar\n`，每次都保留「已替换」提示，当前项
> 推进到下一处）；`cargo test -p projectdocs-shell` **954 passed / 0 failed**。

> ### 修复（Esc 取消搜索丢掉已找到的命中）—— 取消时先 join 再取部分结果
>
> `cancel_search` 调 `job.cancel()` 后立刻 `take_finished()`。`take_finished`
> 只在 `is_done()` 时返回；取消刚发出、线程还没跑到 `done`，于是返回 `None`，
> 已找到的 `hits` 全部丢掉。字段注释却写着「保留已找到的命中」。
>
> **改动**：`SearchJob::take_finished` 对「已取消但未 done」的任务先 `join`
> 线程，再构造 `SearchOutcome`；未取消且未完成仍返回 `None`（保持原语义）。
>
> **验证**：新增 core 测试
> `cancelled_partial_results_survive_immediate_take_finished` 与 app 测试
> `escape_cancel_keeps_partial_hits`（8 MiB 文档、至少 4 处后 Esc，`hits` 非空、
> `complete=false`）；`cargo test -p projectdocs-shell` **953 passed / 0 failed**。

> ### 修复（本屏命中数算出来却没人显示）—— 状态栏追加「本屏 N 处」
>
> `update_search_visible` 每帧算 `visible_hits`，但 `refresh_search_status` 从不读
> 它。用户只能看到全文命中数，滚动到别的屏也没有即时反馈（FR-3.1 的缺口）。
>
> **改动**：抽出纯函数 `search_status_text(st)`，在原有状态句后追加
> `· 本屏 N 处`（N > 0 时）；状态栏只在文字变化时重绘。
>
> **验证**：新增 `status_shows_visible_hit_count`（hit_count=5、visible_hits=2
> → 句子同时含「共 5 处」与「本屏 2 处」）；`cargo test -p projectdocs-shell`
> **952 passed / 0 failed**。

> ### 修复（命中截断时状态栏显示向量长度）—— 用真实 hit_count
>
> `SearchState::progress` 完成时返回 `hits.len()`。超过 `SearchJob::MAX_HITS`
> 时 `hits` 只保留截断后的条数，状态栏会显示「共 100 万处」，而屏幕/排序都知道
> 还有更多。
>
> **改动**：`SearchState` 增加 `hit_count`，`poll_search`/`cancel_search` 从
> `SearchOutcome.hit_count` 写入；`progress` 完成时 `hit_count.max(hits.len())`；
> 重起搜索时清零。
>
> **验证**：新增 `truncated_status_uses_hit_count_not_vec_len`（hits=1、
> hit_count=2,000,000 → 状态数字 2,000,000）；`cargo test -p
> projectdocs-shell` **951 passed / 0 failed**。

> ### 修复（触控板滚轮每次 40 都当一格）—— 分数格累积
>
> `wheel_request` / `wheel_lines` 对小于 120 的 delta 按符号算 1。触控板连续
> 三次 40 会滚三格；一次 80 也会立刻滚一格，细滚动完全失真。
>
> **改动**：`AppState::wheel_accum` + 纯函数 `wheel_steps(delta, accum)`：
> 累加、每 120 才输出一格、余数留到下一次；正反向都按有符号净额处理。
> 正文/树/结果/大纲/预览共用同一累积器。
>
> **验证**：新增 `fractional_wheel_delta_accumulates`（40×3 → 1，80+80 →
> 1 且余 40，-40×3 → -1）；`cargo test -p projectdocs-shell`
> **950 passed / 0 failed**。

> ### 修复（Ctrl+D 第二次起匹配到词的前缀）—— 始终整词
>
> 第一次 Ctrl+D 用 `word_span_at` 选中整词，第二次起 `occurrence_pattern` 因为
> 「已有选区」把 `whole_word` 设为 false。于是 `foo` 会命中 `foobar` 的前三个
> 字节，加出一个错位的多光标。
>
> **改动**：`occurrence_pattern` 始终 `whole_word: true`；Ctrl+D 与
> Ctrl+Shift+L 都走同一口径。
>
> **验证**：新增 `ctrl_d_still_whole_word_after_first_selection`
> （`foo foobar foo` 只命中 0 与 11，不命中 4）；`cargo test -p
> projectdocs-shell` **949 passed / 0 failed**。

> ### 修复（粘贴进来的 CRLF/LF 混进行尾）—— 按文档 EOL 归一化
>
> `EditKey::Paste` 把剪贴板字节原样 `insert`。CRLF 文档里粘贴 LF 文本会出现
> 两种行尾；保存后同一行在不同工具里被算成一行/两行。
>
> **改动**：新增纯函数 `editor::normalize_paste(bytes, eol)`，把 `\r\n`、裸 `\r`、
> `\n` 统一成目标 EOL；Paste 先归一化再插入。其它字节不变。
>
> **验证**：新增 `paste_normalizes_lf_and_crlf_to_the_document_eol`
> （CRLF 目标：`a\nb\r\nc\rd` → `a\r\nb\r\nc\r\nd`；LF 目标反向；无换行不变）；
> `cargo test -p projectdocs-shell` **948 passed / 0 failed**。

> ### 修复（多光标剪切吃掉零宽光标的邻居）—— 只删有选区的光标
>
> `Ctrl+X` 复制成功后直接调 `backspace`。多光标里若一个有选区、一个零宽，
> 零宽那个会额外删掉左边一个字符，而剪贴板里没有它 —— 内容静默消失。
>
> **改动**：`Editor::delete_carets` 增加 `selection_only`；新增
> `delete_selection`，Cut 改调它。`backspace` / `Delete` 仍走原语义。
>
> **验证**：新增 `cut_with_mixed_carets_does_not_delete_unselected_neighbours`
> （选区 1..3 + 零宽 4，剪切后 `abcdef` → `adef`，只删 b/c）；
> `cargo test -p projectdocs-shell` **947 passed / 0 failed**。

> ### 修复（关脏标签把刚写的备份删掉；运行期打开不提示恢复）
>
> `close_tab_now` 无条件 `recovery::discard_for(path)`。用户选 `N` 时
> `write_exit_backup` 刚写完备份，紧接着关标签就把它删掉 —— 等于「不保存」没有
> 备份。另一方面 `offer_backup` 只在启动首帧后调一次；运行期从文件树/快速打开
> 进入一个带备份的文件时，看不到恢复提示。
>
> **改动**：
> 1. `close_tab_now` 先记 `closing_dirty`；只有干净标签才丢弃旧备份，脏标签
>    保留刚写的那一份。
> 2. `open_into_window` 在 `rebuild_after_switch` 之后调用 `offer_backup`；
>    启动路径不变（仍然只在首帧后查一次）。
>
> **验证**：新增 `discard_close_tab_keeps_the_backup_it_wrote`、
> `opening_file_with_backup_offers_recovery`；`cargo test -p
> projectdocs-shell` **946 passed / 0 failed**。

> ### 修复（跨 DPI 显示器不重排）—— 处理 `WM_DPICHANGED`
>
> 窗口被拖到另一块 DPI 不同的显示器时，程序只声明了 per-monitor-v2，却没有处理
> `WM_DPICHANGED`：窗口矩形不按系统建议缩放，字体/行高/侧栏仍按旧 DPI 计算。
> 这是 `research/phase-6/RESULTS-refresh.md` 明确登记过的缺口。
>
> **改动**：`WM_DPICHANGED` 用 `dpi_suggested_window_rect` 把系统建议矩形转成
> `SetWindowPos` 的 `(x,y,w,h)`（宽高至少 1），置 `SIZE_PENDING` 并整窗失效；
> 后续 `WM_SIZE` / `refresh_after_resize` 重算 page_rows、侧栏与预览。
>
> **验证**：新增 `dpi_change_uses_the_suggested_window_rect`（100,200,1100,1000
> → 100,200,1000,800；退化矩形 → 1×1）；`cargo test -p projectdocs-shell`
> **944 passed / 0 failed**。真多显示器手测仍建议在发布前补一次。

> ### 修复（emoji 等非 BMP 字符打不出来）—— 代理对合成一个 `char`
>
> `WM_CHAR` 只做 `char::from_u32(u16)`。Windows 对 emoji 发两条 `WM_CHAR`
> （高代理 + 低代理），两条都解不出字符，于是 emoji 键盘输入被静默丢弃。
>
> **改动**：`AppState::high_surrogate` + `feed_char_unit`：高代理暂存、低代理
> 合成；孤立代理丢弃；普通字符先清半对再返回。合成后的 `char` 仍走同一张
> `CharRoute` 表。
>
> **验证**：新增 `emoji_surrogate_pair_is_inserted_once`（D83D/DE00 → 😀，
> 孤立代理为 None，普通字符不留半对）；`cargo test -p projectdocs-shell`
> **943 passed / 0 failed**。

> ### 修复（打字 → 点击 → 打字被合成一个撤销单元）—— 点击断开批次
>
> `apply_click` 改光标时没调 `doc.break_undo_batch()`；`Document` 的撤销合并
> 仍把点击前后的两段输入算作同一批，Ctrl+Z 一次撤掉两段。
>
> **改动**：非拖动点击在落光标后 `break_undo_batch`；拖动不重复断（一次拖动
> 不应制造几十个空批次）。
>
> **验证**：新增 `click_then_type_is_two_undo_units`（打 x → 点击 → 打 y →
> Ctrl+Z 只撤 y）；`cargo test -p projectdocs-shell` **942 passed / 0 failed**。

> ### 修复（Ctrl+R 确认长期残留）—— 只对紧接的下一次重载有效
>
> `reload_confirm` 只在 `Reload` 分支里写；注释说「任何其它动作都该把它清掉」，
> 但 `run_op` 从未清。第一次 Ctrl+R 提示后去打字/切标签，很久以后再按一次
> Ctrl+R 会直接重载并丢掉未保存内容。
>
> **改动**：`run_op` 对任何非 `Reload` 的动作先清 `reload_confirm`；连续两次
> Ctrl+R 的「提示 → 重载」语义保持不变。
>
> **验证**：新增 `reload_confirmation_is_consumed_once`（Reload → 中间动作 →
> Reload 必须重新提示，紧接的第二次才重载）；`cargo test -p
> projectdocs-shell` **941 passed / 0 failed**。

> ### 修复（另存为后标题/标签/状态栏停在旧路径）—— 比较整串标题
>
> `refresh_title` 只在 `dirty != title_dirty_shown` 时才 `SetWindowTextW`。另存为
> 只换 `title_base`、dirty 不变（保存成功后是 false），于是标题早退在旧路径；
> `settle_save_as` 也没刷新标签名；「保存期间有新编辑」分支同样漏了状态栏/标签。
>
> **改动**：
> 1. `title_dirty_shown: bool` → `title_shown: String`；`refresh_title` 比较
>    完整的 `* ProjectDocs — path` 串，模板或 dirty 任一变化都会重发。
> 2. `settle_save_as` 末尾 `refresh_tabs`；edited_during 另存为分支也更新
>    `status_parts.file_name/bytes`、`refresh_tabs`、`refresh_title`。
>
> **验证**：新增 `save_as_dirty_updates_title_tabs_and_status`（dirty 文档另存为
> 后标题/标签/状态栏都换成新文件名，且没有 `*`）；`cargo test -p
> projectdocs-shell` **940 passed / 0 failed**。

> ### 修复（点预览/搜索条/状态栏穿透到正文）—— 覆盖层先吞点击
>
> `apply_click` 只问 chrome/标签/树/结果/大纲，然后直接落到正文。点预览那一列、
> 顶部搜索条、底部状态栏都会移动正文光标；点搜索条还会把光标放到第一行。
>
> **改动**：`apply_click` 在 chrome 之后先判：
> - 预览：`preview_last_layout.panel.contains`；
> - 顶部通道：搜索条/`Ctrl+G` 输入条可见时，`body.top … +prompt_height` 整条吞掉；
> - 状态栏：`client_h − status_h` 以下整条吞掉。
> 纯几何 `status_bar_at` 单独可测；DPI 为 0 的无效窗口回退到 1.0，避免测试环境
> 把条高算成 0。
>
> **验证**：新增 `preview_click_is_swallowed`、`search_bar_click_is_swallowed`、
> `status_bar_click_is_swallowed`；`cargo test -p projectdocs-shell`
> **940 passed / 0 failed**。

> ### 修复（项目搜索空查询永远「正在搜索」且字符漏进正文）—— 空态 + 吞字符
>
> `Ctrl+Shift+F` 在没有选区时用空查询建 `ResultsState`：`List::start` 状态是
> `Searching`，却没有后台任务，于是永远显示「正在搜索…」。此时敲字母还会走
> `WM_CHAR` 的正文分支，把字写进文档。
>
> **改动**：
> 1. `results::State::Idle` + `List::idle()`；空查询的 `ResultsState::new` 置
>    Idle，顶栏/占位行显示「先选中要搜索的文本」。
> 2. `CharRoute` 增加 `results_idle`：空态列表没有输入框，字符一律 Swallow；
>    `key_ops` 的 results 分支对非导航键也返回空。
>
> **验证**：新增 `project_search_without_selection_is_idle`、
> `typing_while_results_are_idle_does_not_edit_the_document`；`cargo test -p
> projectdocs-shell` **937 passed / 0 failed**。

> ### 修复（折叠后点大纲跳到错误标题）—— 显示行映射到节点，且移动光标
>
> `outline_click` 把 `hit_test` 给的显示行直接当节点下标传给 `Tree::rows`。
> 折叠后显示行 1 可能是节点 2；点击会跳到被折掉的 `## A1`（或别的行），而不是
> 屏幕上看到的 `# B`。它也只滚动、不移动光标。
>
> **改动**：先用 `Folds::visible_nodes` 把显示行映射成节点，再取 `node.line`；
> 跳转后把光标放到该行并 `refollow`。`outline_toggle` 的三角命中仍用同一张
> 可见表（它原本就按显示行取）。
>
> **验证**：新增 `outline_click_after_fold_jumps_to_the_displayed_heading`
> （折掉 A 后点第 2 个显示行，光标必须落在 `# B`）；`cargo test -p
> projectdocs-shell` **935 passed / 0 failed**。

> ### 修复（大纲显示磁盘旧内容）—— 从内存文档解析，编辑后可刷新
>
> `open_outline` 调 `outline::read_file(path)` 读磁盘；编辑标题后打开大纲，看到的
> 仍是文件里的旧标题（甚至与屏幕正文完全无关）。`sync_outline` 又只在路径变化时
> 重开，编辑不会触发刷新。
>
> **改动**：
> 1. `outline_tree_from_active` 从当前 `Document::read_range` 读 ≤ `MAX_BYTES`，
>    `truncated` 按真实长度判定；`open_outline` 改用它，不再读磁盘。
> 2. `WindowRun::outline_dirty`：编辑产生 `Replaced` 时置位；`refresh_outline`
>    见到脏位就从内存重解析，并调用 `sync_folds`。重解析只在刷新/滚动时发生，
>    不进打字热路径。
> 3. 标题数量变化时丢掉按节点下标存的折叠位图，避免折错行。
>
> **验证**：新增 `outline_reads_buffer_not_disk`（磁盘 `# Disk`、内存 `# Memory`，
> 断言大纲是 Memory 且磁盘未变）、`outline_refreshes_after_heading_edit`；
> `cargo test -p projectdocs-shell` **934 passed / 0 failed**。

> ### 修复（快速打开扫描时整段持有清单锁）—— 后台私有构建，完成再换入
>
> `open_quick_open` 的扫描线程 `job.lock().build(...)` 把共享 `Mutex<Catalog>`
> 持有整个遍历（20 万文件约 0.3 s）。主线程每次按键 `refresh_quick` 也要拿同一
> 把锁，于是「按下 Ctrl+P 后马上打字」会卡到扫描结束。
>
> **改动**：`spawn_catalog_build` 在线程里建私有 `Catalog`，扫描完成后一次性
> 换进共享槽；扫描期间主线程锁到的是一份空清单（微秒级）。`Catalog::share_progress`
> 让新旧清单共用同一个 `Arc<Progress>`，进度仍然实时可见。
>
> **验证**：新增 `quick_catalog_build_does_not_hold_the_shared_lock`（阻塞
> `read_dir`，构建期间 `job.try_lock()` 必须成功）；`cargo test -p
> projectdocs-shell` **932 passed / 0 failed**。

> ### 修复（结果列表抢走快速打开/搜索条/正文的 Enter）—— 浮层按顺序收键
>
> 结果列表的键盘分支排在搜索条与快速打开之前，且不检查有没有选中行。于是
> 「快速打开开着 + 结果列表也开着」按 Enter 会打开一条仓库结果；结果列表空着时
> Enter 也不会给正文换行。
>
> **改动**：结果列表只在没有快速打开/搜索条时收键；`Enter` 还要求真有选中行，
> 否则落回正文换行。`Esc`/方向键仍归结果列表。
>
> **验证**：新增 `quick_open_owns_enter_above_results`、
> `results_without_a_selected_row_leave_enter_to_the_document`；`cargo test -p
> projectdocs-shell` **931 passed / 0 failed**。

> ### 修复（modern 下侧栏/结果/大纲/预览多算几行）—— 容量统一扣 chrome
>
> 四处容量公式都只减状态栏与自己的顶栏（结果再加页脚），没减 modern 的
> 标题+菜单+工具栏。600 高窗口里每处多算 4 行，最后一行被画到状态栏下面。
>
> **改动**：抽出 `panel_rows(client_h, status_h, chrome_h, header_h, footer_h, row_h)`
> 与 `chrome_top()`；大纲刷新/滚动、文件树滚动、结果容量/刷新、预览容量全部走它。
> `panel_rows_subtracts_chrome_and_own_header_footer` 直接断言 22 vs 26 行。
>
> **验证**：`cargo test -p projectdocs-shell` **929 passed / 0 failed**。

> ### 修复（modern 正文点击整体偏 2–3 行）—— 命中与绘制共用 `body.top`
>
> `draw_frame` 从 `ChromeRects::body.top` 起画正文（标题 30 + 菜单 24 + 工具栏 30
> = 84 px），而 `apply_click` 只减了标题行（`tab_h` = 30 px）。modern 下点第二行
> 会落到第四行；200% DPI 更明显。
>
> **改动**：`apply_click` 在 modern 下减 `AppState::chrome.body.top`，classic 仍减
> 标签栏；与 `FrameStats::text_top` 同一来源。新增
> `modern_body_click_lands_on_the_clicked_line`（按 800×600、三条 chrome 全开，
> 点第二行断言落在第 1 行）。
>
> **验证**：`cargo test -p projectdocs-shell modern_body_click` 通过；全量
> `cargo test -p projectdocs-shell` **928 passed / 0 failed**。

> ### 修复（多行选区按 Tab 把整段替换成一级缩进）—— 逐行缩进、文字保留
>
> `body_tab` 对任何选区都返回「替换选区」，`Editor::indent` 直接 `insert`。
> 选中三行按 Tab，三行文字消失，只剩四个空格。
>
> **改动**：`Editor::indent` / `outdent` 在有选区时先取选区覆盖的每一行，逐行
> 行首插入/剪掉一级缩进；多行合并成一个事务、一个撤销单元；光标与选区按插入/
> 删除量平移。无选区时仍走原来的光标处插入路径（多光标行为不变）。
>
> **验证**：新增 `tab_on_multiline_selection_indents_each_line`、
> `tab_on_a_single_line_selection_indents_the_line_without_deleting`、
> `shift_tab_on_multiline_selection_outdents_each_line`；`cargo test -p
> projectdocs-shell` **927 passed / 0 failed**。

> ### 修复（关窗确认面板不是真模态）—— 字符、鼠标、其他面板都抢不走它
>
> 面板开着时 `WM_CHAR` 仍把字符送进正文：按 `S` 会先启动保存、再把 `s` 插进文档，
> 保存完成时 `edited_during=true`，窗口不退出还多一个 `s`。鼠标也能点标签/树/
> 工具栏切换文档，结果/预览/大纲的 `Esc/Enter` 还排在面板之前。
>
> **改动**：
> 1. 抽出 `CharRoute`：菜单/关窗面板 → Swallow；`WM_CHAR` 与 `key_ops` 共用。
> 2. `key_ops` 的 close_prompt 分支移到预览/大纲/结果/搜索之前，面板只认 `S/N/Esc`。
> 3. `apply_click` 在 `asking_close` 时直接吞掉点击；单独 `Alt` 不再拉起菜单栏。
> 4. `WindowRun::asking_ctx`：面板打开时冻结 `CloseContext`，`apply_close_choice`
>    用它而不是回答时的 active。
>
> **验证**：新增 `close_prompt_owns_escape_over_overlays`、
> `char_route_swallows_everything_under_the_close_prompt`、
> `close_prompt_blocks_body_mouse`；`cargo test -p projectdocs-shell`
> **925 passed / 0 failed**。

> ### 修复（切标签后搜索命中串到新文档）—— 搜索会话随标签关闭
>
> `rebuild_after_switch` 只重建标题/首屏/高亮/标签/大纲/预览，不碰 `run.search`。
> 在 A 里搜完再点标签 B，搜索条仍显示 A 的「共 N 处」；此时 `Ctrl+Enter` /
> `Alt+Enter` 会拿 A 的偏移在 B 上执行替换。
>
> **改动**：切活动文档时（`activate_document` / `cycle_tab` / 关标签都汇到
> `rebuild_after_switch`）先 `close_search`：取消后台任务、清结果与绘制镜像。
>
> **验证**：新增 `switching_tabs_closes_search_session`；`cargo test -p
> projectdocs-shell` **922 passed / 0 failed**。

> ### 修复（超长行 End/←/Backspace 按 64 KiB 截断）—— 单行 1 MiB 也只删一个字符
>
> `Row::text` 只读一窗（64 KiB），`End` 用 `end_of_text()`、`prev_char` 只扫
> `row.text`。单行超过 64 KiB 时 `End` 停在 64 KiB，`Ctrl+End` 后按 `←` 会跳回
> 64 KiB，`Backspace` 甚至把 `(64 KiB, len)` 当成一次删除。
>
> **改动**：`TextSource` 新增 `line_text_end` / `line_after_eol` /
> `prev_char_offset`（读 head 前最多 4 字节，与行长无关）；`LineEnd`、跨行 ←/→、
> 词移动与退格改读真实行边界；`line_after_eol` 修正 LF/CRLF 识别（2 字节窗口的
> 首字节判定）。
>
> **验证**：新增 `long_line_end_and_char_moves_go_beyond_the_first_window`、
> `backspace_at_eof_on_a_one_megabyte_line_deletes_one_char`；`cargo test -p
> projectdocs-shell` **921 passed / 0 failed**（含原有跨行/词移动断言）。

> ### 修复（多光标第二次输入把字序写反）—— 光标按累计位移落点
>
> `Editor::insert` 给每个光标算新位置时只用「自己的起点 + 插入长度」。低位插入会
> 把高位光标整体右移，于是除最低那个之外，光标全落在插入字符**之前**：两个光标
> 各打 `XY` 会得到 `"XYabc\nYXdef\n"`。
>
> **改动**：按编辑起点升序累计 `插入长度 − 被替换长度`，每个光标加上所有更低
> 起点的净位移；与删除路径的 `shift_before` 同一口径。测试同时修正了旧断言
> （第二个光标应为 6，不是 5）。
>
> **验证**：新增 `multi_cursor_second_keystroke_keeps_order`；`cargo test -p
> projectdocs-shell multi_cursor` 全绿。

> ### 修复（取消关标签后残留待关状态）—— 下一次关窗不再关错标签
>
> `ScrollOp::CancelClose` 原来只收起面板，不清 `closing_tab`；关标签面板按 Esc 后
> 再关窗，面板的 N/S 会配对到上一次那个标签。现在 Esc 同时清 `closing_tab` 与
> `close_session`，并刷新标签栏。
>
> **验证**：新增 `cancel_close_prompt_clears_pending_tab`、
> `cancel_close_session_clears_window_session`；`cargo test -p projectdocs-shell`
> 全绿。

> ### 修复（关窗只问当前标签）—— 后台未保存标签不再静默丢失
>
> **一句话结论**：`close_context` 原来只取 `active` 的 dirty；编辑 A、切到干净的 B
> 再关窗，A 既不询问也不备份。现在关窗先收集**所有未保存标签**，按标签顺序逐个问；
> 全部处理完才退出。已保存的标签不打扰。
>
> **改动**：
>
> 1. `WindowRun::close_session` + `CloseSession`（路径队列）—— 用路径而不是下标，
>    避免关标签/切标签导致下标漂移；关窗期间不关标签，所以没有「最后一个标签关不掉」
>    的边界。
> 2. `request_close` 不再只看 active：无脏直接退；`--quit-without-save` 仍不问但
>    对每个脏标签写备份；有保存在跑则等它完成再推进。
> 3. `apply_close_choice` 的窗口分支走 `apply_close_session_choice`：`S` 起保存并
>    在 `then_maybe_quit` 里推进，`N` 为当前标签写备份后推进，`Esc` 取消整个会话。
> 4. `quit_now(backup=true)` 改为遍历所有脏缓冲写备份（原来只写 active）。
>
> **验证**：新增 `dirty_buffer_paths_reports_background_dirty_and_skips_clean`、
> `close_session_asks_each_dirty_buffer_once`、
> `close_session_stays_on_current_after_failed_or_edited_save`、
> `backup_writes_every_dirty_buffer_not_just_active`；`cargo test -p projectdocs-shell`
> **916 passed / 0 failed**。

> ### 修复（状态变了、画面跟不上）—— 失效区 / 最大化状态 / 尺寸变化
>
> **一句话结论**：三处「状态已经变了，屏幕上还是旧的」各修一处成因 ——
> `WM_PAINT` 不再只信自己记的脏区域（与 `BeginPaint` 的真实失效矩形取并集）；
> 最大化状态每帧以 `IsZoomed` 为准回写；尺寸变化后由主线程重算侧栏 / 预览 /
> 浮层的「一屏几行」。另顺手修掉「保存失败后关窗面板要等下一次事件才出现」。
>
> **症状与成因**：
>
> 1. **最大化 / 拉伸后保留旧窗口内容**（旧标题行、旧状态栏、正文停在旧右缘），
>    要等下一次整窗失效才「闪一下」恢复。成因：`WM_SIZE` 的 `InvalidateRect(None)`
>    还没被 `WM_PAINT` 消费时，一条 hover 的同步重绘把 `pending` 改成窄带；
>    `paint` 只画窄带，而 `EndPaint` 把整窗失效区标记为已处理 —— 少画的像素
>    再也不会被要求重画。`AppState::last_painted` 的注释其实已经指出「失效矩形才
>    是真正要画的」，但实现选错了那一侧。
> 2. **最大化图标 / `WM_NCHITTEST` 的最大化判断落后一帧**：字段文档与注释都写着
>    「缓存由 `paint` / `WM_SIZE` 刷新」，而 `paint` 从来没写过它。
> 3. **最大化后侧栏底部一条空白、预览少几行、快速打开浮层停在旧宽度**：这些
>    行数是主线程按 `client_size` 算的，`WM_SIZE` 只更新了 `page_rows` 与状态栏容量。
> 4. **保存失败（为退出而保存）后，关窗面板要等下一次鼠标 / 按键才回来**：那条
>    路径只写了 `pending`，没有发重绘。
>
> **改动**：
>
> 1. `DirtyRegion::for_paint_rect`：`pending ∪ ps.rcPaint 覆盖的带`；整窗失效直接
>    退化成 `whole_window`。`WM_PAINT` 把 `ps.rcPaint` 传给 `paint`，`paint` 用
>    **本帧**的 chrome 几何判带（与 `draw_frame` 同一份 `ChromeRects`）。删掉
>    `AppState::last_painted`。
> 2. `invalidate_with` 记账从「覆盖」改成「合并」：一个消息间隙里的两处状态变化
>    不再互相抹掉脏位。
> 3. `refresh_maximized`：一次 `IsZoomed` + 回写缓存，`paint` 每帧调；`WM_SIZE`
>    复用同一次查询的返回值。
> 4. `SIZE_PENDING`（原子）+ 消息泵末尾的 `refresh_after_resize`：只重算开着的
>    面板，重算过才补一次整窗失效。标志的消费点在「本轮 `ScrollOp` 全部执行完」
>    之后 —— `window_button_click` 的 `ShowWindow(SW_MAXIMIZE)` 会同步派发
>    `WM_SIZE`，检查放前面会漏掉它。
> 5. `then_maybe_quit` 的 `Stay` 分支补 `refresh_tabs` + 正文重绘。
> 6. `paint` 里的 `dpi_scale` 收敛成一帧一次（几何、脏区、`draw_frame` 同一个值）。
>
> **验证**：`cargo test --workspace` **1740 passed / 0 failed**（本批 +11；
> shell 911）。真窗口 200% DPI、同一文件在 `2000×1240` 与最大化之间来回：
> 修复前侧栏三档都是 **9 行**（底部整块空白）；修复后 **24 → 44 → 24** 行
> （[refresh-prefix-maximized.png](research/phase-6/data/shots/refresh-prefix-maximized.png) /
> [refresh-fixed-maximized.png](research/phase-6/data/shots/refresh-fixed-maximized.png)）。
> 完整审查（含「确认存在但刻意不改」的三条边界）见
> [research/phase-6/RESULTS-refresh.md](research/phase-6/RESULTS-refresh.md)。

> ### 阶段六批次 6 —— 缺省 modern + 收尾
>
> **一句话结论**：`--chrome=modern` 从本批起是缺省；`--chrome=classic`
> 仍是阶段六之前的旧外观。`run.ps1 -Verify` 全绿（零警告 / 1730 tests /
> 10 项基准）。
>
> **改动**：
>
> 1. `ChromeMode::DEFAULT` 与 `#[default]` 都翻成 `Modern`；单测同时断言
>    `DEFAULT` 与 `Default::default()`。
> 2. `--help` 新增 `--chrome <模式>`，写明 modern（缺省）/ classic / `PDC_CHROME`。
> 3. README 的「自绘窗口 chrome」「多文档 + 标签栏」「菜单栏」「工具栏」四处
>    同步缺省值与 classic 回退；SPEC §2.8 状态改为批次 −1…6 全部交付。
> 4. 批次 0 的临时窗口探针名称从代码与 PLAN 移除（grep 无匹配）。
>
> **复测**：`run.ps1 -Verify` T3 76,668 µs（预算 120,000）；`--chrome-probe`
> 1024×640 / 1440×900 / classic 三组 `ok=true`；T1 eager 的 modern 与 classic
> 分布重叠（p50 60.1–70.6 ms，受本轮机器负载影响），lazy 模式的预热失败对
> 两种 chrome 完全相同、是既有基准模式问题。完整数字见
> [research/phase-6/RESULTS-chrome.md](research/phase-6/RESULTS-chrome.md)。

> ### 阶段六批次 5 —— 标签拖拽排序（FR-8.12）
>
> **一句话结论**：`--chrome=modern` 的标签现在可以拖动排序；超过 4 逻辑像素
> 才进入拖动，落点画 2 px 竖线，松手后活动文件跟着被拖的那一个，而不是下标。
>
> **新增**：
>
> 1. `tabbar::Drag`：纯状态机（起点 / 阈值 / 插入位 / 指示线 x），4 px 阈值按
>    `scale` 换算；插入位按槽位中心判定。
> 2. `Documents::move_buffer(from, to)`：`remove + insert` 的最终下标语义；
>    搬之前记活动文件路径，搬完按路径重定位。
> 3. `view::draw_tab_strip`：拖动期间不画 hover / 关闭格，在所有标签之后画
>    2 px `selection_bg` 竖线。
> 4. 取消：`Esc`（`handle_key` 在菜单层之前只放 `Esc`）、指针拖出标题行、
>    `WM_ACTIVATE` 失活。拖动期间其它键盘全部吞掉。
>
> **验证**：`cargo test --release -p projectdocs-shell` **901 passed / 0 failed**
> （批次 2 后 894，本批 +7）；真窗口 192 DPI 截图见
> [research/phase-6/RESULTS-batch-5.md](research/phase-6/RESULTS-batch-5.md)。
> **边界**：不撕离窗口（PLAN §6）；classic 模式不启动拖动。

> ### 阶段六批次 2 —— 标签进标题行（FR-8.3 / 8.3a）
>
> **一句话结论**：`--chrome=modern` 的标题行现在是完整的标签条 —— 关闭格、
> 中键、`Ctrl+1…9`、标签右键菜单、溢出列表；单文档时只显示一个活动标题单元，
> 开第二个文件时标题左缘与关闭格都不跳。
>
> **新增**：
>
> 1. 关闭格：`TabLayout.close` 每槽一个 16 px 格；只在活动 / hover 的标签上画
>    并可点（`hit_test_with`），点它走**已有的**未保存确认链。单文档的关闭格
>    按「两个标签时第一个槽宽」算 x，`1 → 2 → 1` 不位移。
> 2. 中键关标签：`WM_MBUTTONDOWN` → `ScrollOp::MiddleClick`，先切到目标标签
>    再走确认面板，关非活动标签不改变用户正在看的文档。
> 3. `Ctrl+1…9` → `ScrollOp::ActivateTab`（`9` = 最后一个）；`key_ops` 单测
>    钉住「`Ctrl+Shift+1` 不是位置性快捷键」。
> 4. 标签右键：`关闭标签 / 复制文件名 / 复制完整路径`，复用菜单层的
>    `PopupLayout` / 绘制 / 键盘状态机；关闭与复制作用于**右键那个标签**。
> 5. 溢出列表：溢出钮 `▾` → 动态 popup；行 = 文件名 + 活动 / 脏标记 `●`；
>    窗口高度装不下时显示末尾 N 项，早先的标签仍可用 `Ctrl+1…8` 直达。
> 6. 单文档：`layout_in_active` 返回空槽位；标题行画一个活动标题单元。
>
> **修掉的 bug**：
>
> - 多标签绘制把**槽位下标**当成**标签下标**（滚动窗口下会画错活动标签 /
>   关闭格）。现在统一 `i = slot_i + layout.first`；活动底色也按 `active - first`
>   找槽。
> - 单文档标题没有可命中的关闭格（`tabs_last_layout` 是空布局）；现在写入
>   一份「只有 close、没有 slots」的布局。
>
> **验证**：`cargo test --release -p projectdocs-shell` **894 passed / 0 failed**
> （批次 4 后 886，本批 +8）；真窗口 192 DPI 截图见
> [research/phase-6/RESULTS-batch-2.md](research/phase-6/RESULTS-batch-2.md)。
> **边界**：溢出列表不做滚动菜单（PLAN §6），只显示装得下的末尾若干项；
> 经典模式标签一行未改。

> ### 阶段六批次 4 —— 自绘工具栏（FR-8.6）
>
> **一句话结论**：`--chrome=modern` 现在有一条 30 px 工具栏 —— 八个
> 「图标 + 中文标签」按钮、三组分隔线、右端路径条；hover / 按下 / 禁用 / 已开
> 四态可辨，点击与菜单项走**同一个** `dispatch_command`。
>
> **新增**：
>
> 1. `toolbar.rs`：八个按钮的常量宽度表、16×16 图标折线数据、`layout` 的
>    三档收缩顺序、命中。零 Win32，8 条单测。
> 2. `view::draw_toolbar`：底 + 分隔线 + 图标（`MoveToEx/LineTo`）+ 标签 +
>    路径条（`DT_PATH_ELLIPSIS`）。图标不用 Unicode 字形，避免缺字形豆腐块。
> 3. 工具按钮读 `AppState::toolbar_ctx`；每个 `ScrollOp` 结束由
>    `publish_toolbar_ctx` 刷新，只有「工具栏看得见的状态」变化才失效
>    `toolbar_only()` 那一条带。开关项与菜单勾选态同源（一条交叉测试同时展开
>    菜单与工具栏两边）。
> 4. 窄窗口：先挤掉路径条，再从右端整按钮让出；文字标签**永不成只剩图标**。
>
> **顺手修掉的既有缺陷**：
>
> - **窗口变大时只重画新暴露的 L 形区域**：1024×640 拉到 1600×900 会看到
>   「两套窗口控件 + 两条状态栏」。`WM_SIZE` 末尾补一次全窗
>   `InvalidateRect`，让下一次 `WM_PAINT` 的裁剪区覆盖整个客户区。
> - `.hidden/shot.ps1` 只认标题以 `ProjectDocs` 开头的窗口；未保存时标题是
>   `* ProjectDocs`，于是「脏文档截图」永远找不到窗口。现在先去掉前导 `* `。
>
> **验证**：`cargo test --release -p projectdocs-shell` **886 passed / 0 failed**
> （本批次 +10）；`cargo test --workspace` 1715 passed / 0 failed。真窗口
> 1024×640 @ 192 DPI 截图：hover / 点击「换行」后状态栏变为
> 「自动换行: 开」；窄窗 7 个按钮、1600 px 宽 8 个按钮 + 路径条；
> 点击「保存」后磁盘长度 907 → 908 且 mtime 更新。
> BREAKING（行为）：`--chrome=modern` 的客户区再少 30 px（工具栏）；
> classic 仍不画工具栏，绘制与之前逐字节相同。

> ### 阶段六批次 3 —— 自绘菜单栏（FR-8.4 / 8.7）
>
> **一句话结论**：`--chrome=modern` 现在有一条真菜单栏 —— 六张顶级菜单、鼠标与
> 键盘两条路径、弹出层最后画在正文之上；`Alt` / `F10` / `Alt+<助记>` 都能打开，
> `Esc` 两级退出。菜单项点击与快捷键走**同一条** `ScrollOp` 动作路径。
>
> **新增**：
>
> 1. `commands.rs`：37 条命令的元数据表 + `CommandContext` + `ops()`。菜单与工具栏
>    将来读同一份「哪一项可用 / 哪一项勾着」，所以不存在两处状态各说各话。
> 2. `menu.rs`：六张菜单（文件 / 编辑 / 选择 / 搜索 / 查看 / 转到）、菜单栏与弹出层
>    的纯几何布局、命中、`Focus` 状态机、`MenuKey` 翻译。零 Win32，全部可在
>    `cargo test` 里断言。
> 3. 打开菜单时**冻结** `CommandContext`（FR-8.4.6）；切换菜单复用同一份冻结值，
>    所以项不会在光标下变灰 / 变亮。
> 4. `DirtyRegion` 从 3 个布尔扩到 6 个；标题行 hover 只脏 `title_only()`，
>    菜单栏 hover 只脏 `menu_only()`，弹出层开合才脏 `menu_and_body()`。
> 5. 侧栏 / 预览 / 快速打开新增 `layout_in(..., top_offset)`：modern 下从
>    `ChromeRects::body.top` 起，不再盖住标题行与菜单栏；classic 传 0，保持原样。
>
> **顺手修掉的既有缺陷**：
>
> - `WM_SYSKEYDOWN` 从未被处理 —— 真实窗口上 `Alt+Z`（软换行）、
>   `Shift+Alt+1/0`（大纲整折 / 整展）一直没生效。本批次补上该分支，把同一批键位
>   交给既有 `handle_key`。
> - `F3` / `Shift+F3` 的 `in_search_only` 标错，导致「快捷键 → 命令」交叉断言
>   暴露出 `key_ops` 在正文模式下不产出它们。已改成 `true`。
> - 菜单开着时按 `Alt+F4` 会被吞掉（`PassSystem` 分支返回了 `LRESULT(0)`）；
>   现在先关菜单，再原样交回 `DefWindowProcW`。
> - **光标画进 chrome**：`caret_rect` 的坐标是相对正文区左上角的，绘制层却直接
>   当客户区坐标用 —— modern 下光标会画进菜单栏，classic 下会画进标签栏。现在
>   绘制主 / 额外光标时补 `body.top`，并由一条像素测试钉住。
> - `chrome_h` 只在 `draw_title` 的帧里赋值；打字触发的 body-only 帧会让 IME
>   候选框跳到正文顶上。现在只要 `frame.chrome` 存在就写这个**几何**值。
> - 菜单开着按 `Alt+F4` 会弹出「选择」菜单而不是关窗：`VK_F4 = 0x73`，而
>   `char::from_u32(0x73) == 's'`，助记键路径把 F4 当成了 `Alt+S`。新增
>   `menu::mnemonic_for_vk`，只认大写字母 VK 段 `0x41..=0x5A`。
>
> **本批次引入后抓到并已修**：
>
> - 弹出层宽度没乘 DPI：真窗口上 `Ctrl+Shift+S` 直接溢出到正文上；
> - hover 判据写成「hover 项 ≠ 当前菜单」而不是「hover **变化**」：键盘 `→`
>   切到编辑菜单后，任何一条与指针无关的 `WM_MOUSEMOVE` 都会把菜单弹回文件。
>
> **验证**：`cargo test --release -p projectdocs-shell` **876 passed / 0 failed**
> （本批次 +39）；`cargo test --workspace` 1705 passed / 0 failed。新增菜单像素测试、28 个键位的
> 「快捷键 → 命令」交叉断言、`MENU_LESS_KEYS` 反向断言；真窗口 1024×640 @ 192 DPI
> 截图见 [research/phase-6/RESULTS-batch-3.md](research/phase-6/RESULTS-batch-3.md)。
> 菜单开着时敲 `x` 再 `Esc`，文档仍是 907 字节、无脏标记。
> BREAKING（行为）：`--chrome=modern` 下 `Alt+<字母>` 与 `F10` 现在归菜单栏；
> classic 模式不画菜单层，但 `Alt+Z` 等键位在两种模式下都开始真正生效。

> ### 阶段六批次 1c —— 三个用户可见缺陷：启动黑窗 / 最大化排版错位 / 标题栏拖不动
>
> **一句话结论**：三条都是真缺陷，根因全在**窗口层**（PE 子系统 / `WM_NCCALCSIZE` /
> `WM_NCHITTEST`），不是配置问题。每条都有一份**真窗口取证**（截图 + 探针输出），
> 整份取证与复跑方式见
> [research/phase-6/RESULTS-batch-1c.md](research/phase-6/RESULTS-batch-1c.md)。
>
> 1. **启动时的黑色命令行窗口**。进程是控制台子系统（PE subsystem = 3），`conhost`
>    在 `main` **之前**就建好了窗口 —— 实测「`ShowWindow(SW_HIDE)` / 每 12 ms 重藏 /
>    `FreeConsole()`」三种做法分别还剩 **134 / 79 / 76 ms** 可见（`conhost` 在 ≈300 ms
>    才显示它）。改成 **GUI 子系统**（`windows_subsystem = "windows"`，`not(test)`
>    排除测试 harness），再用新模块 `console.rs` 在 `main` 第一行把标准流接回
>    「谁启动了本进程」那条控制台：双击 → 接 `NUL`（没有窗口、`println!` 也不会 panic）、
>    从 cmd/PowerShell 敲 → `AttachConsole` + `CONOUT$`、重定向/管道 → **原样保留**。
>    实测：进程里**没有** `ConsoleWindowClass`；`cmd /c`、`> out.txt`、`| Out-String`
>    三种捕获都照常。**代价如实记下**：PowerShell 的 `$x = & editor …` 捕获不到输出
>    （它判 PE 子系统位决定要不要等子进程），`run.ps1` 的 T3 与大纲探针两处已改成管道形态。
> 2. **最大化 / 拖窗口后排版错位**（只剩左上角一块内容、其余全黑）。`WM_NCCALCSIZE`
>    里用 `GetWindowRect` 算最大化内缩，而**那一刻它还是旧窗口矩形** —— 实测
>    `win=1600x1000 work=3840x2064 d=(-1120,-532)`，客户区被推到窗口之外
>    （原点在窗口坐标 `(-1108,-520)`），截图里那块 2720×1531 与算式逐像素吻合。
>    改成「客户区 = 工作区」，并加一条几何判据（提议矩形必须真的盖住工作区）+ `WM_SIZE`
>    里的自愈（客户区比窗口大 / 未最大化时两者不等 → 补 `SWP_FRAMECHANGED`）。
> 3. **标题栏拖不动窗口**（只有最左 8 px 能拖）。单文档时标签区铺满整条标题行，而
>    `Hit::Tabs` 一律 `HTCLIENT`。实测探针：整条标题行只有 `x=10` 是 `HTCAPTION`。
>    新增 `chrome::drags_window(hit, on_tab)`：真的指着标签才是控件，标签区的空白
>    也是拖动区（同时保住双击最大化与 Aero Snap）。修完实测：普通状态拖动
>    (80,40)→(340,220)，从最大化拖出 → 还原 + 移动 + 排版正常。
> 4. **「打开文件 - 安全警告／发布者：未知发布者」**。那是文件的 `Zone.Identifier`
>    数据流（网络来源标记）引起的，弹窗发生在**进程创建之前**。新模块 `motw.rs` 在
>    首帧之后删掉自己那份流（第二次双击起不再弹；失败静默），发行打包侧补
>    `Unblock-File`。**第一次仍会弹** —— 这一点写在 `RELEASE.txt` 与 README 里，
>    彻底消除需要代码签名证书。
>
> **新增 15 条断言**（chrome 4 / app 2 / console 6 / motw 3，其中 motw 那条用真文件
> 造 `Zone.Identifier` 流再删）；`cargo test --workspace` 0 failed（shell 837 passed）。
> BREAKING（行为）：`editor.exe` 从控制台子系统变成 GUI 子系统；PowerShell 里
> `$x = & editor …` 不再能捕获输出。

> ### 交互缺陷修复 —— 拖选闪烁 / 选区偏移 / 滚轮
>
> **一句话结论**：拖选闪烁与选区偏移是**两条真 bug**，已修且各带造红验证；
> 滚轮经 `PostMessage` 与真实滚轮两种探针实测，**代码路径正常**
> （`top_line` 0→3→6→9，方向/步长/读量都对），根因在窗口的
> `SW_SHOWNOACTIVATE`（不激活）与系统滚轮路由。
>
> **修了什么**：
>
> 1. **字宽/行高/行号槽**。`app::metrics()` 过去用 `row_h × 0.55` **猜**字宽、
>    `(5×char_w + row_h/2).max(56)` 猜行号槽；而绘制侧用的是
>    `GetTextMetricsW` 的 `tmAveCharWidth` / `tmHeight` 与
>    `digits × char_w + GUTTER_PADDING`。造红实验实测：**命中侧字宽 11 vs 绘制侧 8**
>    （差 37.5%）、行号槽 **88 vs 100**。→ 新增 `view::body_metrics()`，
>    建同一支字体、问同一台 GDI、用与绘制逐字相同的算式。
> 2. **列数**。`app` 三处都是 `(w - 100) / char_w`，与绘制的
>    `(w - text_x) / char_w` 无关（`100` vs 真实 `text_x` 56/112）→
>    排版列数每一档都偏少，拖到最右边也选不满一行。→ 新增 `app::body_columns()` 唯一来源。
> 3. **拖选闪烁**。`WM_MOUSEMOVE` 每条都投 `ClickAt{drag:true}`，而邮箱只合并
>    `Scroll` → 每秒上千次「整屏重排 + `UpdateWindow` 同步全屏重绘」
>    （GDI 无双缓冲，"刷背景→画字" 肉眼可见地闪），同时主线程积压让选区追不上鼠标。
>    → 邮箱也合并连续拖动；拖动路径改 `invalidate_later`（只标脏，让系统合并 `WM_PAINT`）。
>    滚动仍同步（`scroll` 基准量的是单帧耗时，拖动量的是流畅度）。
> 4. `measure_body_font` 按 `scale` 缓存（一次命中路径上被调 4 次，每次约 10 µs）。
>
> **新增 6 条回归断言**，全部造红验证过（其中一条第一版是**假断言**，
> 用反解 `text_x` + 一个字宽容差，把旧魔数放回去照样绿 —— 已改成直接对
> `FrameStats.gutter_width` 精确比较）。实测与取证过程见
> [research/phase-6/RESULTS-interaction.md](research/phase-6/RESULTS-interaction.md)。

> ### 阶段五批次 1 —— 正则搜索 + 捕获组（FR-3.3 / FR-3.6 后半）
>
> **一句话结论**：搜索条 **`Alt+E`** 打开正则、`--regex` 是命令行入口；零依赖
> RE2 子集（单遍无锚 Pike VM）在 1 GiB 上首结果 **15–244 ms**（视模式），
> 无命中的全扫 **0.6 s**；替换支持 `$1` / `${n}` 与 `\u \l \U \L`，全部替换仍是
> **一个**撤销单元。
>
> **能干什么**：字面量（含 UTF-8）、`.`（一个完整 UTF-8 字符）、字符类（ASCII）、
> `* + ? {n,m}`（含懒惰）、`|`、`(...)` / `(?:...)`、`^ $ \b \B \A \z`、`\d \w \s`；
> 语法错误报**字节位置**。替换：`$0` / `$1`–`$99` / `${n}`、`$$`、`\u \l \U \L \E`
> （合法 UTF-8 用 Unicode 大小写，非法字节退化为 ASCII）。
>
> **明确不支持**（编译期拒绝并报位置）：反向引用、环视、命名组、Unicode 属性类、
> 非 ASCII 字符类、可匹配空串的模式。单处匹配上界 **1 MiB**；项目级搜索与 `#文本`
> 仍是字面量。完整实测、7 条真 bug 与可复跑命令见
> [research/phase-5/RESULTS-regex.md](research/phase-5/RESULTS-regex.md)。

> ### 阶段五批次 5 —— 自绘 UI 的像素验收
>
> **一句话结论**：`view/pixel_tests.rs` 用 `CreateDIBSection` 建一块 32 位内存
> DIB，把合成 `Frame` 交给**生产绘制函数** `draw_frame`，然后直接读 BGRA 断言
> 颜色块与墨迹。不需要窗口、截图工具或人眼。
>
> **覆盖**：标签栏（底色 / 活动标签 / 脏标记 / 标题墨迹）、文件树（底色 /
> 1 px 分隔线 / 行墨迹）、快速打开（输入条 / 浮层 / 选中条 / 空候选）、结果列表、
> 大纲、预览（顶栏 / 代码块底框）、主光标 + 两个额外光标、状态栏、五套主题。
>
> **抓到并修复**：正文行号槽的底色从 `y = 0` 铺到全高，且画在标签栏 / 快速打开
> 之后 —— 会把标签左段、快速打开输入条、全窗预览左缘刷成 `gutter_bg`；空候选时
> `cover` 只按 `popup.bottom` 算，正文还会从输入条底下画上来。修法是 `gutter_top`
> （标签栏底 / 浮层底缘）、`body_visible`（整窗预览不画正文）与
> `cover.max(input.bottom)`。
>
> **如实边界**：合成帧 + `draw_frame`，不是窗口合成（无 DWM / 遮挡 / 多显示器），
> 也不是 golden image（字形随字体版本变，不做逐像素比对）。完整测试与边界见
> [research/phase-5/RESULTS-ui-pixels.md](research/phase-5/RESULTS-ui-pixels.md)。

> ### 阶段五批次 4 —— 滚动 / refollow 合成
>
> **一句话结论**：滚轮 / Page 的步长不再按「显示缓冲行」算，而是按
> `compose_visible_rows` 的**可见段表**算；`refollow` 也用同一张表决定顶行/顶段。
> 新增 `ScrollRequest::ToPosition { line, seg }`，滚动层仍然只有一个执行点。
>
> **口径**：`Lines/Page` 从当前 `(top_line, top_seg)` 在合成表里的下标开始 ±；
> 出表 / `ToEnd` 退回旧的「按显示缓冲行」路径；没有折叠时直接交给 `scroll` 的
> 视觉行路径。`ToPosition` 在没有精确索引时仍按既有纪律把 `seg` 夹成 0。
>
> **如实边界**：正文绘制仍用 `Viewport.rows` 的连续缓冲行窗口；折叠的**视觉隐藏**
> 不在本批。完整测试与边界见
> [research/phase-5/RESULTS-scroll-fold.md](research/phase-5/RESULTS-scroll-fold.md)。

> ### 阶段五批次 3 —— 软换行 × 折叠合成
>
> **一句话结论**：折叠给出「这一屏有哪些缓冲行」，软换行给出「一行占几个视觉行」；
> `compose_visible_rows` 把两者展开成一张**可见段表**，`↑/↓` / `PageUp/Down` /
> `Ctrl+Alt+↑/↓` 加光标与鼠标命中都读它。被折叠的行不出现，折成三段的行按三个
> 屏幕行参与移动。
>
> **口径**：每段用 `layout_line(seg, 0, …)` 真排一遍（Tab 在续行重算），与
> `TextView` 的排版同一条规则；`caret` 的纵向算法一行未改。
>
> **如实边界**：本批只合成**光标上下与鼠标命中**；滚动步长、`refollow` 的可见性
> 由批次 4 接续，正文绘制仍走原有路径。完整测试与边界见
> [research/phase-5/RESULTS-wrap-fold.md](research/phase-5/RESULTS-wrap-fold.md)。

> ### 阶段五批次 2 —— 多光标 / 列选择（FR-2.3）
>
> **一句话结论**：`Ctrl+Alt+↑↓` 加同列光标、`Ctrl+D` 加下一处、`Ctrl+Shift+D`
> 跳过一处、`Ctrl+Shift+L` 选中所有出现、`Ctrl+单击` 加光标、`Alt+拖动` 列选择；
> 所有光标一起编辑，**一次按键仍然是一个撤销单元**。
>
> **模型**：主光标 + `extras`（排序 / 去重 / 合并重叠选区）。插入 / 退格 / Delete /
> 缩进 / 反缩进 / 复制剪切对全部光标生效；多光标删除先合并区间、再从后往前，并修正
> 高位光标被低位删除顶出的偏移。列选择按**缓冲行 + 屏幕列**在每行放一个光标。
> 绘制走 `caret_pixel` 的同一条坐标链；状态栏显示 `· N 个光标`。
>
> **如实边界**：最多 **1 万**光标；`Ctrl+Shift+L` / `Ctrl+D` 的模式（选区 / 词）
> ≤ **4096 字节**；撤销会收起多光标；列选择按缓冲行 / 屏幕列（软换行时不按视觉段
> 拆）；额外光标只画光标条，不画当前行竖线。完整测试与 7 条真 bug 见
> [research/phase-5/RESULTS-multicursor.md](research/phase-5/RESULTS-multicursor.md)。

> ### 阶段四已交付并验收 —— 编辑体验 + 可编程接口，T3 从 1055 ms 到 47 ms
>
> **一句话结论**：阶段四计划的三批（欠账清偿 / 编辑体验 / 可编程接口）与并行的
> T3 调查全部交付；`run.ps1 -Verify` **10 项硬断言全过**，T3 两次实测
> **47,233 / 67,833 µs**（均 ≤ 120,000），`cargo test --workspace` **1528 passed / 0 failed**、
> release **零警告**，基准 **15 个**。
>
> **本阶段新增的用户可见能力**：`--wrap` / `Alt+Z` 软换行、实时重载（指纹比对）、
> IME 候选框定位、`--save-as --encoding/--eol` 换编码导出、`--diff` 行级统一 diff、
> `Alt+P` 全量替换预览、`--lines` / `--replace` 行区间读写、`--select` / `--pipe`
> 选区管道。完整实测、15 条真 bug 与下一阶段候选见
> [research/phase-4/RESULTS-phase-4.md](research/phase-4/RESULTS-phase-4.md)。
>
> **文档对齐**：SPEC §11 补「阶段四」交付表与缺项标注，README 状态 / 路线图 / 索引
> 同步，`run.ps1` 的 T3 说明从「已知会红、1055 ms」改成「已修复、再红就是回归」；
> 新增 3 条 `conformance` 判据（当前状态必须写阶段四已交付、SPEC 必须有
> 阶段四一节、「不能干什么」不得含阶段四已交付项）。

> ### 阶段四批次 2.1 —— `--diff` 从「明确报错」变成行级统一 diff
>
> **一句话结论**：`editor --diff <a> <b>` 现在输出真正的统一 diff 到 stdout，
> 不开窗口、成功即退出 **0**；`--json` 一行给出统计 + 同一份 diff。
> **1 GiB vs 1 GiB 的峰值额外内存实测 2,097,152 B（2 MiB）** —— 相同文件与只改
> 一字节都是，因为先做字节级前后缀裁剪，只有中间段才建行表。
>
> 终态：`cargo test --workspace` **1503 passed / 0 failed**、
> `cargo build --release` **零警告**、`run.ps1 -Verify` **9 项硬断言全过**
> （T3 **46,912 µs** ≤ 120,000）。新增第 **14** 个基准 `diff`。

### 新增

- **阶段四 2.1：`--diff <a> <b>`（行级统一 diff）**
  - **新模块 `crates/core/src/diff.rs`**（无第三方依赖）：
    - **字节级前后缀裁剪**：相同文件只付两个 1 MiB 缓冲；只改一行时中间段只剩那一行
      附近。1 GiB 相同文件 `bytes_read = 2,147,483,648`、`table_bytes = 0`。
    - **中间段行表**：每行 `hash: u64` + `offset: u64`；上限 12,000,000 行。
      超了 `degraded = true`，**不假装逐行比较**。
    - **对齐算法**：小中间段（`n+m ≤ 20,000`，`D ≤ 1024`）走 Myers（重复行里也能
      给出最小编辑）；大中间段走前瞻贪心（`O(W)` 额外空间）。两者都断言「按顺序
      应用编辑后重建 B」。
    - **统一 diff 模型**：`Hunk` / `DiffLine` / `LineKind`，输出上限 200,000 行 /
      16 MiB；超了只保留**完整的** hunk 并报 `truncated`。
  - **CLI（`crates/shell/src/main.rs` 的 `diff_run`）**：统一 diff 走 stdout、
    一行摘要走 stderr；`--json` 是**一行**（`probe:"diff"` + `identical` /
    `added` / `removed` / `hunks` / `bytes_read` / `table_bytes` / `unified_diff`）。
    `--diff` 不再走退出码 3；常量 `EXIT_UNSUPPORTED: u8 = 3` **保留但无人使用**
    （编号不换含义），`--help` 的「未实现」一节现在是「没有未实现的命令行选项」。
  - **新基准 `benches/src/bin/diff.rs`**：带记账型全局分配器（只统计本线程），
    硬断言「相同文件 `identical == true` 且峰值 ≤ 8 MiB」「非降级/非截断时
    `hunks > 0`」「峰值 ≤ 512 MiB」。`--mutate` 复制一份并在中间改一字节，
    用来量「1 GiB vs 1 GiB 只改一行」。
  - **测试 +19**：identical / insert / delete / replace / 远距双 hunk / 邻接合并 /
    边界上下文 / 无末尾行尾 / 仅有行尾差异 / CRLF 与 LF / 非法 UTF-8 /
    空文件双向 / hunk 重建 B / **120 组随机重建** / 重复行仍是一个 hunk /
    输出上界 / 行表上界降级 / 计数器。

  #### 本机实测（`diff` 基准，release）

  | 场景 | 耗时 p50 | 峰值额外内存 | 结果 |
  |---|---|---:|---:|---|
  | 8 MiB vs 8 MiB 相同 | **9,114 µs** | **2,097,152 B** | `identical`，0 hunk |
  | **1 GiB vs 1 GiB 相同** | **1,040,022 µs** | **2,097,152 B** | `identical`，`table_bytes=0` |
  | **1 GiB vs 1 GiB 只改一字节** | **1,242,259 µs** | **2,097,152 B** | +1 −1，**1 个 hunk**，行表 **224 B** |
  | 1 GiB vs 8 MiB（全不同，最坏） | 1,681,704 µs | 336,592,913 B | 行表 8.9M 行；输出超上界 → `truncated` |

  #### 如实边界（写进代码与 README，不藏）

  - **行尾风格不参与行比较**：只有 `CRLF` / `LF` 不同的文件判 `eol_only:true`、
    `hunks` 为空 —— 不输出「看起来一模一样的 −/+ 对」。最后一行有没有行尾**参与**
    比较（`"a"` 与 `"a\n"` 不同，输出带 `\ No newline at end of file`）。
  - **统一 diff 的输出行尾统一为 `\n`**；非 UTF-8 在默认模式原样写 stdout，
    `--json` 里按 `from_utf8_lossy` 显示（附加 `diff_bytes` 给精确大小）。
  - **重复行里的替换位置不保证「看起来最自然」**：`s1g.bin` 全行几乎相同，
    Myers 仍给出最小编辑（1 个 hunk），但可能把 `+` 放在重复段的开头、`-` 放在末尾。
    这是「最小编辑」而非「最像人写的位置」，不影响重建结果。
  - **大中间段降级**：行数 > 12M 时 `degraded:true`、`hunks` 为空，只报行数统计；
    **单 hunk 超过输出上界**时也会 `truncated:true` 且 `hunks` 可能为 0 —— 两种
    情况都不输出半截 hunk。

- **阶段四 2.2：全量替换预览 —— 从「前 K 处 80 字节」变成真 hunk**
  - **核心（`crates/core/src/search.rs` + `diff.rs`）**：
    - `preview_replace_diff` 按命中簇生成真 hunk：每簇只读前后 **64 KiB** 窗口，
      不读全文；行号由 `Document::line_of_offset` 查；窗口内把命中**从后往前**
      替换后交给 `diff::diff_lines`（与 `--diff` 同一套 Myers / 前瞻贪心 +
      `Hunk` / `DiffLine` 模型）。
    - `FileDiff` 新增 `DiffScope`：`ReplacementPreview` 明确说明
      `old_lines` / `new_lines` 是 0（没有数全文），`hunks` / `added` / `removed` /
      `bytes_read` / `truncated` 是真的。
    - 输出上界 `PREVIEW_MAX_HUNKS = 2000`；超了 `truncated:true`，已收集的 hunk
      仍完整。`ReplacePreview::DIFF_NOTE` 从「全量 diff 未实现」改成指向本函数。
  - **编辑器（`crates/shell`）**：替换条里 **`Alt+P`**。生成的真 hunk 写成一份
    **只读 `*.diff` 快照**，再用现有标签栏打开 —— 滚动 / 搜索 / `Diff` 高亮 /
    只读标记 / 切标签全部复用。文件落在
    `%LOCALAPPDATA%\ProjectDocs\preview\`（回退 `%APPDATA%` / `%TEMP%` /
    仓库 `.pdc-tmp/preview/`），写新预览时删 1 天前的旧文件并最多留 8 份。
    没有可见差异时**不写空文件**，只在状态栏说明。
    - `open_into_window` 增加 `record_recent`：预览文件**不进最近文件**
      （否则会在最近列表里留下会被清理的临时路径）。
    - 打开预览前先收起搜索条（它属于上一个文档的编辑会话）。
  - **命令行（`--preview-replace`）**：
    `--preview-replace --find <模式> --replace-with <文本> [--case-sensitive]
    [--whole-word] [--json] <文件>` —— 与 `Alt+P` 走**同一条**核心路径，
    输出统一 diff 到 stdout，**不写文件**；成功退出 0（没有命中也是 0）。
    `--find` 的模式不合法（空 / 正则元字符）退出 2。
  - **测试 +11**（core 4 / `replace_preview` 5 / 搜索条键盘 1 / 参数 1）：
    真 hunk 与上下文、同一行多处命中、文档绝对行号、无命中的空预览、
    文件名安全化与上限、只读 diff 写入、旧预览清理与保留份数、`Alt+P` 只在替换条、
    参数组合校验。
  - **如实边界**：窗口是 64 KiB，超长行可能只带行的一部分作为上下文（旧/新两边
    同一段，不伪造差异）；预览是**快照**，不随后续编辑自动更新；超过 2000 个
    hunk 时截断；正则与捕获组仍不支持。终态：**1514 passed / 0 failed**、
    release **零警告**、`-Verify` **9 项全过**（T3 **50,123 µs**）。

- **阶段四 2.3：行区间读写 —— 1 GiB 改第 100 万行，读 98 KB、写 120 B**
  - **新模块 `crates/core/src/lines.rs`**：细粒度行锚点（`<文件>.pdlines`）。
    - **按字节步长**（[`LINE_ANCHOR_STEP`] = **48 KiB**）而不是按行数：按行设步长会让
      「查询读多少字节」取决于行有多长（每行 4 KB 的日志里 6 万行是 240 MB），
      而判据要的是**与文件大小无关的上界**。
    - 1 GiB → **21,847 条锚点**（约 350 KB 侧车）；查询 = 二分锚点（**不读文件**）
      → 逐块读一个步长 → 数行到目标。
    - 侧车与 `.pdindex` 同一套**三项信任**（len + mtime 纳秒 + 首 1 MiB 哈希）+
      临时文件原子 rename；加载只读 1 MiB。
    - **删除侧车**（`invalidate`）：改写之后调用，下次打开重建。
  - **`Document::end_edit_without_undo`（新）**：提交当前事务但**不压撤销单元、
    不读任何字节**。`end_edit` 为构造逆操作会在任何含删除的事务上读一遍整份文档
    （1 GiB ≈ 1 s），而那笔读量与 2.3 的判据直接冲突。headless 一次性改写没有
    撤销消费者，所以走这条；交互式编辑**仍用 `end_edit`**（否则 `Ctrl+Z` 失效）。
  - **`Document::read_bytes`（新）**：所有 `read_range` / `read_range_into` 实际
    拷出的字节数。它与 `line_reads` / `undo_reads` 是**三笔独立的账**。
  - **CLI**：
    - `--lines a:b <文件>`：把那几行写到 stdout；`--json` 一行给 `text` /
      `bytes` / `query_bytes_read` / `anchors_cached` / `total_lines`。
    - `--replace a:b <文件> --with-file <路径> | --with-text <文本>`：改完保存；
      `--json` 一行给 `strategy` / `bytes_written` / `locate_bytes_read` /
      `doc_bytes_read`。
    - 三种组合（`--lines` / `--replace` / 都不给）各自校验，缺一半、两个都给、
      与 `--diff` / `--preview-replace` 混用**都是参数错误（2）**。
  - **新基准 `benches/src/bin/lines.rs`** 并**接进 `-Verify`**（PLAN §7 要求新增的
    那条硬断言）：定位读 ≤ 128 KiB、等长改写 `bytes_written == 改动字节`、
    `doc_bytes_read == 0`。
  - **测试 +8**（core 5 条锚点 + 2 条 `Document` + 1 条参数）：9 种换行形态逐行对拍、
    3 MiB / 49k 行的大文件、侧车往返与失效、区间读取、无撤销提交、读字节计数。

  #### 本机实测（`lines` 基准，release，1 GiB / 第 100 万行）

  | 指标 | 实测 | 判据 |
  |---|---:|---|
  | 定位读量（起点 + 终点两次） | **98,424 B** | ≤ 128 KiB ✅ |
  | 等长改写写出字节 | **120 B**（= 那一行的长度） | == 改动字节 ✅ |
  | 等长改写的档位 | **`in-place`** | 只写改动字节 ✅ |
  | `end_edit_without_undo` 的文档读量 | **0 B** | 不读全文 ✅ |
  | 变长改写 | **`rewrite`**，写 1,073,741,706 B | 如实报全量 ✅ |
  | 行锚点 | **21,847 条**（1 GiB） | 与 `LineIndex` 各算各的账 |

  #### 如实边界

  - **建索引那一遍要读全文**（1 GiB = 1,073,741,824 B），与 `LineIndex` 的全文扫描
    同一笔账，只发生一次；`index_build_reads` 单列，**不计入判据**。之后走侧车
    （实测 93 ms → 8 ms）。
  - **变长改写是全量重写**（1 GiB 约 1.07 GB 写出）—— 等长档「只写改动字节」的
    前提正是「长度不变」。CLI 会在 `strategy` 字段如实报 `rewrite`。
  - **写完删侧车**：`.pdlines` 描述的是写之前那一份，删掉比留着更安全（留着会被
    三项信任判为不匹配，但删掉能让下次重建少一次失望）。

- **阶段四 2.4：选区管道 —— `--select` / `--pipe` / `--in-place`（FR-7.2 / FR-7.3）**
  - **三种形态**（各自明确，互斥的组合都是参数错误）：
    | 命令行 | 做什么 | 写文件吗 |
    |---|---|---|
    | `--select a:b <文件>` | 选区写到 stdout | 不 |
    | `--pipe-range a:b --pipe "<命令>" <文件>` | 选区 → 命令 stdin，输出到 stdout | 不（默认）|
    | 同上 + `--in-place` | 输出**替换选区**并保存 | **是** |
  - **安全边界**（`--pipe` 是本仓库唯一执行外部程序的地方）：
    - 命令**只来自命令行**，不接受文档内容 / 环境变量里的字符串；
    - `Command::new(程序).args(参数)` 直接执行，**不经过 shell** ——
      `|` `>` `&&` 只是参数，不会被解释；
    - `--pipe` 的字符串按空白切分；要传含空格的参数用 `--pipe-cmd`（可重复）；
    - **默认不写文件**，`--in-place` 是显式选择。
  - **读量与 2.3 同一条口径**：选区定位走 `.pdlines`，写回走
    `end_edit_without_undo` + 分层保存；`--json` 一行给 in/out 字节数、
    `locate_bytes_read` / `doc_bytes_read`、`strategy` / `bytes_written`。
  - **顺带修掉一个 2.3 的真 bug（被 2.4 的测试逼出来的）**：`read_line_range` 的
    右端原本用 `offset_of_line(last)` 取「最后一行的**行首**」，于是
    `--lines 1:N` 在 N 行的文件上少还最后一行、`--lines N:N` 直接报越界。
    现在右端走 `end_of_line`（`line == 总行数` 时给文件长度），并新增
    `read_line_range_can_end_on_the_last_line_without_a_trailing_newline` 钉住它。
  - **测试 +4**：参数组合校验（6 种非法组合）、最后一行无行尾的区间读、
    越界尾端、以及 `lines::tests` 里新增的 2 条。

> ### 阶段四批次 1.1 补完 —— 软换行**完整接线**（1.1a–d）
>
> **一句话结论**：1.1 交付的「折行层 + 探针」现在已经接进实时编辑器：
> 光标 / 选区 / 鼠标命中 / 当前行高亮 / 行号槽 / 滚轮与 Page / Up-Down /
> 高亮 / `Ctrl+End` 全部走**视觉行映射**；`--wrap` 与 `Alt+Z` 是用户可见的开关，
> **关掉时仍与 1.1 之前逐字节等价**。
>
> 终态：`cargo test --workspace` **1483 passed / 0 failed**、
> `cargo build --release` **零警告**、`run.ps1 -Verify` **9 项硬断言全过**
> （T3 **43,544 µs** ≤ 120,000）。`--wrap-probe` 实测
> **100 行 ×127 列 @80 → 100 缓冲行 / 200 视觉行 / 折 100 次**。
>
> **本批最重要的一条不是新功能，而是修掉了两条假绿/真 bug**：
> ① 旧 `--wrap-probe` 对 100 行样本报 **42/42/0** 并退出 0（两边同一行预算截断 +
> `layout_line` 自带横向截断使判据永不红）；② `rebuild_viewport` 把**行号**
> 当**字节偏移**传给 `load_window`（只有第 0 行碰巧对）。两条都有会红的单测。

> ### 阶段四批次 1（编辑体验）已交付 —— 三件完整、软换行到「层 + 探针」
>
> **一句话结论**：另存为换编码（流式转码）、实时重载（指纹比对）、IME 候选框定位三件
> **完整交付**；软换行只交付了**折行层与无屏幕探针**，**没有**接进实时编辑器——
> 因为缺「视觉行 ↔ 缓冲行」映射，接上去会让光标 / 选区画错行，比不换行更糟。
> `cargo test --workspace` **1443 passed / 0 failed、零警告**、`-Verify` **9 项全过**。
> 完整实测见 [research/phase-4/RESULTS-batch-1.md](research/phase-4/RESULTS-batch-1.md)。
>
> **能干什么（本批新增）**：`--save-as <目标> --encoding <名> [--eol <名>]` 换编码/换行
> 导出（6 编码 + 3 换行，永远全量重写，Latin-1 有损如实计数）；文件被外部改时**干净文档
> 自动重载、脏文档提示 + `Ctrl+R` 两次确认**（`--reload-probe --mutate` 四模式可造红）；
> 输入法候选框 / 合成串**贴到光标处**（`ImmSetCompositionWindow` 客户区 /
> `ImmSetCandidateWindow` 屏幕）。
>
> **未做（如实）**：软换行的**实时接线**（折行层 `crates/text/src/wrap.rs` 与
> `--wrap-probe` 已交付并测过；编辑器仍横向截断）；交互式 `Ctrl+Shift+S` 的编码下拉框
> （下拉框属于自绘 UI，另一批）。
>
> **后续（同日）**：软换行的实时接线已由 **1.1a–d** 补完（见上一条）。

### 新增

- **阶段四 1.1a–d：软换行完整接线**（`5fc5e33` / `c30a814` / `464e739`）

  #### 1.1a 修 `--wrap-probe` 的假绿判据（`5fc5e33`）

  旧探针用同一个 `rows = 40` 预算跑两次：文件超过 42 行时两边都被截断，
  100 行 ×127 列 @80 实测报 **42 缓冲行 / 42 视觉行 / 折 0 次**并退出 0。
  另一条 `max_columns ≤ columns` 也永远不会红 —— `layout_line` 自己就会横向截断。
  现在先用 `for_each_line` + `wrap::segments` 算**独立参照**，再要求 `TextView`
  产出逐项相等；窗口里确实有超宽行时视觉行数必须真的多出来。没有超宽行时
  `skipped=no_long_line`，不静默算通过。新增 **8** 条纯函数判据测试，其中
  `the_old_budget_cannot_be_green_any_more` 直接复现 42/42/0 并断言它必须红。

  #### 1.1b 视觉行携带段元数据（`c30a814`）

  `RenderedRow` 增加 `seg`（行内字节区间）/ `seg_index` / `start_col` / `offset`
  （绝对字节偏移）。`TextView::set_top_segment` 让视口落在一条长行的中间段；
  被跳过的段仍然真的排一遍以累计 `start_col`（续行 Tab 制表位从段首重算）。
  **顺带修掉一个真 bug**：`wrap_columns == 1` 时汉字（2 列）被 `layout_line`
  当截断整字吞掉；段排版改用 `max_cols.max(2)`。`--wrap-probe` 增加端到端
  **段覆盖断言**：每缓冲行的段从 0 开始、首尾相接、铺满整行，段号与 `start_col`
  连续（JSON 新增 `segments_ok`）。

  #### 1.1c–d 视觉行映射接进实时编辑器 + 开关（`464e739`）

  - **新模块 `crates/shell/src/visual.rs`**：row ↔ `(line_no, seg_start, start_col)`
    双向映射（`row_of` / `row_of_col` / `row_at_y` / `line_rows` / `buffer_col`），
    15 条单测。
  - **光标**：`caret_rect_in` / `hit_test_in` / `selection_rows_in` 全部走视觉行；
    段内列由 `Row::column_in` / `offset_in` 计算（Tab 从段首重算）。续行的选区
    按段拆矩形；鼠标命中的「宽字符落在哪一半」仍只有一处实现。
  - **滚动**：`Viewport` 增加 `top_seg` / `wrap`；滚轮与 Page 按视觉行推进。
    向下用 `rows[k].offset` 精确重排（不查索引）；向上先看顶行内部，再读
    **一个** ≤128 KiB 的回看窗口并把行表拼接（帧读取预算不破）。`Ctrl+End`
    取最后 `page+2` 个视觉行。
  - **高亮**：按缓冲行**分组扫一次**，再把整行码元区间按**字节**切到各段。
    单测 `abcde\t// comment` 钉住「续行 Tab 重算后码元下标不同」这一格
    （按码元直接拼接会错 1 格）。
  - **绘制**：续行不重复画行号槽；当前行带 / 选区 / 光标都用视觉行。
  - **上下移动**：`caret::Page::Visual` 视觉行表；Up/Down 走相邻视觉行并保
    **视觉列**（`Row::rel_at_column_in` 保证「列→字节→列」恒等，连按不漂）。
    折叠开着时仍按可见缓冲行（两张表合成留后续）。
  - **开关**：`--wrap`（列宽 = 窗口正文列数）、`--wrap-columns N`（隐含启用）、
    运行时 `Alt+Z`；会话偏好 `WrapPref` 是原子量，新开文件自动跟随。

  **顺带修掉一个沿途发现的老 bug**：`rebuild_viewport` 把 `top_line`（行号）当成
  `load_window` 的 `offset`（字节偏移）传 —— 只有第 0 行碰巧对；滚动到第 N 行
  再编辑会从字节 N 开始重排。现在显式传 `(top_line, top_offset, top_seg)`，
  单测 `rebuild_viewport_uses_the_byte_offset_and_top_segment` 用第 1 行第 1 段钉住。

  **测试**：workspace **1483 passed / 0 failed**（+40）；不换行时视觉行版与旧
  Grid 版**逐 offset / 逐像素**相等（`unwrapped_visual_functions_match_...`）。
  `-Verify` **9 项全过**，T3 **43,544 µs**。

- **阶段四批次 1：编辑体验四项**（`a4c00f5` / `4ba6971` / `359dcba` / `c384d26`）

  #### 1.4 另存为换编码 / 换行符（`a4c00f5`）

  新模块 `crates/text/src/transcode.rs`（流式 `Converter`：解码 → 换行归一化 → 编码，
  **27** 单测）+ `crates/shell/src/save_convert.rs`（按 1 MiB 读→转→写→原子替换，**10**
  单测）。**永远是全量重写**（换编码后每字节含义都变）。语义是**导出**：原文件不动、
  编辑器不接管目标（否则下次 `Ctrl+S` 会写坏它）。首版**四个真 bug**：UTF-8/UTF-16 的
  块边界半个字符被吞（`LineDecoder` 只给 GB18030 维护 carry-over）、空文档转 UTF-16 漏
  BOM、一条断言写反（GB18030 比 UTF-8 **短**）。

  #### 1.2 实时重载（`4ba6971`）

  `crates/shell/src/reload.rs`：`Fingerprint`（len + mtime 纳秒 + exists）、`Watch`
  （每 1 秒节流一次 `stat`）、`Change` / `Decision` 判据。**用指纹比对而非
  `ReadDirectoryChangesW`** —— 后者要常驻句柄 + 阻塞线程，与「空闲不烧 CPU」冲突。
  干净文档自动重载、脏文档提示（`Ctrl+R` 两次确认）。**自己保存后 rebless** 基线（否则
  每次保存都报假警报）。`--reload-probe --mutate {none|equal|append|delete}` 四模式可造红。

  #### 1.3 IME 合成串 / 候选框定位（`359dcba`）

  `crates/shell/src/ime.rs`：`composition_point` / `candidate_point` 纯算术（**7** 单测），
  `place_at_caret` 是 `ImmSet*` 薄壳。**两类窗口两个原点**（合成串客户区、候选列表屏幕）
  显式分开。上屏的字符本就对（`WM_CHAR` 不丢不吞），本批只补位置。

  #### 1.1 软换行的折行层（`c384d26`）

  `crates/text/src/wrap.rs`：`segments(bytes, 列宽)` 按列切视觉行（**14** 单测，含「关掉
  换行时逐字节等价」「不拆宽字符」「5120 上界仍生效」）。`TextView::set_wrap` 让一行产出
  多个 `RenderedRow`。`--wrap-probe` 无屏幕实测（20 行 ×127 列在 80 列下 → 40 视觉行）。
  **实时编辑器暂不启用**（缺视觉行映射，见 README 能力表该行的 ⚠️ 说明）。

> ### 阶段三（上）（项目与 Markdown）已交付并验收 —— 批次 0–4
>
> **一句话结论**：编辑器从「一次只能开一个文件」变成**能开一个项目**，
> 而且每一步都带着一条「会红」的断言。`cargo test --workspace`
> **1347 passed / 0 failed、零警告**、`run.ps1 -Verify` 的 **8 项基准硬断言全过**。
> 完整实测、偏差归因与三条方法论收获见
> [research/phase-3/RESULTS-phase-3.md](research/phase-3/RESULTS-phase-3.md)。
>
> **能干什么（本阶段新增）**：
> `Tab` 插入缩进 / `Shift+Tab` 反缩进（四种模式各自明确）；
> Markdown 粗体/斜体（`Context` 仍是 1 字节）；**5 套主题 + `F6` 热切换**；
> **选区内搜索**（`Alt+R`）；**多文档** + **标签栏**（`Ctrl+Tab` / `Ctrl+W`）；
> **文件树**（`Ctrl+B`，启动读目录 **0** 次）；**快速打开**（`Ctrl+P`，20 万文件 3 字符 **8 ms**）；
> **链式查询**（`文件:行` / `@符号` / `#文本`）；**最近文件**（零配置）；
> **项目搜索**（`Ctrl+Shift+F`，遵守 `.gitignore`，首结果 **120 ms**、取消 **267 µs**）；
> **Markdown 大纲**（`Ctrl+Shift+O`）+ **按标题折叠** + **自绘预览**（`Ctrl+Shift+V`，
> 大文档滚动读量**恒定 75,776 B**）+ **预览跟随正文滚动**。
>
> **不能干什么（如实清单）**：**T3 冷启动→可输入 p50 1055 ms**（预算 120 ms，
> **超 9 倍**，与文件大小线性相关，**根因未定位**）；**导入标准格式主题**（FR-4.4 后半）；
> **`@符号` 不是真符号索引**（不区分作用域、会被注释/字符串骗到）；
> `#文本` 有上界（2000 文件 × 1 MiB）；**预览双向滚动同步**；
> **正文的真粗体字形**（靠颜色区分）；正则搜索；多光标 / 列选择；`--diff`；
> 自动换行；IME 合成串；另存为换编码/换行符；落盘模式真正的落盘；实时重载。
>
> **一条「打点挖出坏消息」的记录**：开工包要求给 T3 打点。打出来的数字是
> **1055 ms**（超预算 9 倍）。首版归因（「`finalize_t1` 的重绘」）是**错的**——
> 实测该函数只有 5.7 ms。用文件大小做梯度实测后才确认：空文件 ~1.7 ms、8 MiB ~13 ms、
> 100 MiB ~121 ms、1 GiB ~1233 ms（≈1 ms/MB）。**阈值没有放宽，归因已在 SPEC 里更正。**

> ### 阶段二（编辑与高亮）已交付并验收 —— P0–P9
>
> **一句话结论**：打开时间仍与文件大小无关（1 GiB 首屏 **189 µs**），而且现在**能编辑**了 ——
> 单键 **88 µs**、保存等长档只写 **1 个字节**、1 GiB 搜索首结果 **1.7 ms**、
> 一屏高亮 **48 µs**，四条硬指标的余量都在 100 倍以上。
> `cargo test --workspace` **866 passed / 0 failed、零警告**。
> 完整实测与偏差归因见 [research/phase-2/RESULTS.md](research/phase-2/RESULTS.md)
> （§12 未实现清单、§13 诚实性抽查、§15 bug 总表）。
>
> **能干什么**：打开任意大小文件；编辑（光标/选区/键盘/鼠标/剪贴板）；撤销重做；
> 保存（三档策略 + 原子替换 + 进度 + 取消）；另存为；关窗未保存确认；崩溃备份与恢复；
> 三层搜索与替换（`Ctrl+F`/`Ctrl+H`）；语法高亮（31 份定义的结构色 + 四档降级；**批次 0.5 后是 45 份**）；
> 超长行保护；以及阶段一全部能力。
>
> **不能干什么**：**正则搜索**（FR-3.3，输入元字符被拒绝并报位置）、**多主题**
> （只有 1 套深色，FR-4.4 要 5 套）、**另存为换编码/换行符**（FR-2.8 后半）、
> **Markdown 粗体/斜体**（FR-5.1 六类里唯一未达）、HTML/XML 标签名、
> **15 个语言变体回落纯文本**、项目级搜索 / 选区范围内搜索 / 替换的全量 diff、
> 多光标 / 列选择、Markdown 预览 / 大纲 / 折叠、文件树 / 快速打开、**`--diff`**（退出码 3）、
> **落盘模式真正的落盘**、**实时重载**、自动换行、`Tab` 插入制表符、IME 合成串渲染。
>
> **两条「不粉饰」的实测记录**：
> ① 启动 T1 在**脏机器**（CPU 占用 54–94%）上 p50 是 **44–53 ms**（`t1_us_min` 35.7–38.8 ms），
> 阶段一在空闲机器上是 **38.4 ms** —— 差异在 `window_shown`（系统合成延迟），不在代码里；
> ② `run.ps1 -Bench` 里 `search` 用的 `needle` 在 `s1g.bin` 里**不存在**，所以那一行
> 验证的是「无命中扫完 436 ms」而不是「1 s 出首结果」——两个口径都写在 RESULTS §13.4。

> ### 阶段四已开工 —— 批次 0：欠账清偿，T3 从「超预算 9 倍」到达标
>
> **一句话结论**：本批次把阶段三留下的**假数字**与**假判据**清干净了，其中最大的一件是
> **T3（冷启动 → 可输入）从 1055 ms 降到 43–50 ms** —— 而且
> **「打开时间与文件大小无关」这条核心主张，现在在启动路径上也成立了**
> （1 GiB 43–50 ms vs 8 MiB 45–53 ms，同一量级）。
>
> 终态：`cargo test --workspace` **1366 passed / 0 failed**、`cargo build --release`
> **零警告**、`run.ps1 -Verify` 的 **9 项基准硬断言全过（含新增的 T3）**，退出码 **0**。
> 计划见 [research/phase-4/PLAN.md](research/phase-4/PLAN.md)，T3 取证见
> [research/phase-4/T3-INVESTIGATION.md](research/phase-4/T3-INVESTIGATION.md)。

### 新增

- **阶段四批次 0：六项欠账 + T3 根因定位与修复**

  #### 0.1 `--json` 的 `t3_us` 恒为 0（`515c8d0`）

  取值写在 `metrics.timeline` 构造处，而那比 `TRACE_INPUT_READY` 的打点**早 170 行** ——
  于是永远取到 `None`，永远报 0。人读报告直读 trace 所以一直是对的：**只有 `--json`
  的消费者被骗，而没有任何测试消费这个字段**，所以藏了一整个阶段。

  修法：取值挪到打点之后回填；并给 JSON 补一个 **`t3_measured`** —— 因为 `t3_us: 0`
  在「没测到」（`--quit-after-first-frame`）与「真的是 0 µs」两种语义下**字节相同**。
  `Timeline` 同时去掉 `Copy`（只留 `Clone`）：`Copy` 会让「回填到了副本上」静默成立，
  而那正是这个 bug 的同一种形态。

  #### 0.2 `--quickopen-probe` 的判据在测「0 命中的查询有多快」（`650c5fc`）

  探针用三条**写死**的查询 `["f1", "f", "fil"]` 做验收，而 `f1` 在真实源码树上几乎必然
  0 命中 —— 于是这条探针在绝大多数仓库上**永远红**，而它与「3 字符 < 100 ms」那条真验收
  捆在同一个 `ok` 里，把那条指标的可信度一起拖垮。

  **这是阶段二 `search` 的 `needle` 假断言在第二个地方复发**。修法照那次的思路：
  查询**从清单里的真实文件名推出来**，判据改成「推得出才要求命中」，推不出就跳过并**明说**
  理由。JSON 补 `derived` / `query_source`，让读的人能判断「这次测的是真东西还是空串」。

  #### 0.5 14 份语法定义补齐（`039c5c4`）

  `DISTINCT_LANGUAGES` **31 → 45**：Haskell / Elixir / Erlang / Clojure / Nim / Julia /
  R / LaTeX / Fortran / MATLAB / Ada / VimScript / Protobuf / GraphQL。
  `Assembly` **刻意不补**（助记符不是关键字，用「标识符 → 关键字」判据会得到几百行表和
  大量错色），理由写进代码注释并由单测钉住。

  几个语言踩到的坑（都写进了定义注释）：**VimScript 的 `"` 是行注释不是字符串**；
  **Fortran / Ada 是大小写不敏感**，而扫描器的二分查找是敏感的 —— 故用双表
  （**没有**改扫描器的通用行为，那会让 C/Rust 的 `Let` 变关键字）；
  **Haskell `{- -}` 与 Julia `#= =#` 是可嵌套的**，而 `Context` 只编码 2 层 —— 按不嵌套
  实现并**明确标注为已知降级**，不假装支持。

  **三处我不满意、如实记录**：MATLAB 的 `'` 转置与字符串同字符（`A'` 会染到行尾）、
  VimScript 的 Vim9 `echo "str"` 被当注释、Haskell/Ada 的 `'`（`foldl'` / `Integer'Image`
  判成未闭合字符字面量）。三者都需要扫描器支持「看前一个字节」，不在本批次范围。

  #### 0.7 `-Verify` 加 T3 硬断言，并让它诚实地红（`8584b87`）

  加之前：`-Verify` 8 项全绿，对「启动超预算 9 倍」**一个字都不说**。加之后第 ⑤ 项
  三条判据缺一不可：`t3_measured` 为真（「没测到」不能当成 0 µs）、
  `t3_us == marks.input_ready`（守口径）、`t3_us ≤ 120000 µs`（守预算）。

  **它当时是红的，而且是有意为之** —— 一条永远绿的自查，对已知缺陷什么也没说。
  阈值一个字没动（120 ms 从头到尾没变过）。

  #### 附：修掉一处「测试在测别人状态」的隔离缺陷（`65eb977`）

  `opening_a_file_records_it_in_its_own_workspace` 断言「只有 1 条」，但它走**生产路径**
  → `recent_dir()` —— 一个**进程级共享**的 store 目录。上一次运行的条目被 `load` 读回、
  被 `merged` 并进去，断言就成了「这次跑的时候磁盘上还有几条」的函数（`left: 3`）。

  这是 `9c4cbda` 那批隔离缺陷的同一病根，只是介质从 `static` 换成了文件系统。
  这个红**差点被误判成语法表回归**（它在 `039c5c4` 之后第一次出现、单独跑也红）；
  做了「父提交 + 同一份残留也红」的对照才敢判定无关。

  > **造红实验的一条教训**：去掉修复后仍然绿，**不等于**修复没用 —— 可能只是缺陷的
  > 前置条件（磁盘残留）当前不成立。必须先造出残留才谈得上造红。

  #### T3：从「根因未定位」到钉死在一行（`9624c95` + `9a11302` + `b9c36fd`）

  | | 结果 |
  |---|---|
  | 修复前（1 GiB） | 1,066,140 / 1,093,360 / 1,132,418 µs |
  | **修复后（1 GiB）** | **41,849 / 38,607 / 48,232 µs**（约 **−96%**） |
  | 修复后（8 MiB） | 45–53 ms —— **与 1 GiB 同量级** |

  **根因**：`app.rs` 建 `Editing` 时那一行 `doc.offset_of_line(opened.view.top_line())`。
  打开后片段行数**未知** → `LineSource` 回退到按 I/O 数行 → **扫完整个文件**去回答一个
  它本来就已知道的答案（`top_line == 0`）。实测 **1,056,855 µs**，≈0.97 ms/MB。

  **修法**：打开路径上 `top_line` 恒为 0（四条论证：`TextView::new` 的初值、
  `load_first_screen` → `layout_from(base_line=0, skip=0)`、只有 `apply_scroll`/`refollow`
  能搬它而它们都在首帧之后、`--goto-*` 只改 `AppState::viewport` 不碰光标），
  于是起点直接给 0，一次字节都不读；`debug_assert_eq!(top_line, 0)` 守着那条前提。
  两处重复实现（`run_window` 与 `open_into_window`）抽成了 `start_of_view_top`。

  **为什么阶段三没指到这里**：阶段三量的是 T3 的**绝对值**梯度，然后去**首帧之前**
  找线性项 —— 而它在首帧**之后**。把「T3 − T1 净增量」当成被测量重新扫一遍，
  才一次打点就钉死在那一行。

  三个被**实测**排除的解释（都不是靠推理）：① 「一条积压的系统消息派发要 1 s」——
  `--quit-after-first-frame` 根本不进消息循环，墙钟仍 1.45 s；② 诊断输出 —— 完全不输出时
  更慢（2,454 ms）；③ 索引线程 —— `--no-index` 只省 6%，有侧车时 1 秒照旧。

### 变更

- **阶段四 0.3 / 0.4：README 能力表与 `--help` 对齐**（`2e86854`）
  阶段三交付后两者都落后整整一个阶段（README 十条能力标着 ❌、`--help` 四条已做完的
  仍列在「还没有的功能」里）。新增 **7 条文档一致性测试**（`crates/conformance/tests/
  alignment.rs`），判据是**跨两份文档对拍**而不是「提了没有」。三条造红实验验过会红。
  同时把 `--help` 那一节改成**从 `UNIMPLEMENTED_FEATURES` 常量渲染**（修根因）。
  `SPEC.md` 里「FR-4.4 主题只有 1 套」「FR-5.1 强调未做」两行**就地标注阶段三已补**。

### 实测（阶段四批次 0，本机）

| 指标 | 修复前 | 修复后 | 判定 |
|---|---|---|---|
| **T3（1 GiB）** | 1055 ms（超 9 倍） | **43–50 ms** | ✅ 预算 120 ms |
| **T3（8 MiB）** | ~13 ms | 45–53 ms | ✅ 同一量级 |
| `--json` 的 `t3_us` | 恒 0 | == `marks.input_ready`，另有 `t3_measured` | ✅ |
| `--quickopen-probe crates\core\src` | 退出 1（`f1` 0 命中） | **退出 0**，三条查询都真命中 | ✅ |
| `DISTINCT_LANGUAGES` | 31 | **45** | ✅ |
| 测试 | 1347 | **1366** | ✅ 0 失败 |
| `-Verify` | 8 项（T3 不在内） | **9 项全过**，退出 0 | ✅ |

> ### 阶段四已开工 —— 批次 0 的文档对齐（0.3 / 0.4）
>
> **一句话结论**：阶段三交付后，**README 的能力表与 `--help` 的「还没有的功能」都落后了
> 整整一个阶段**（十条能力已做完却仍标 ❌）。本次把它们对齐，并新增 **7 条文档一致性
> 测试**把这件事钉住 —— 三条造红实验都验过会红。
>
> `cargo test --workspace` **1354 passed / 0 failed**、`cargo build --release` **零警告**、
> `run.ps1 -Verify` 的 **8 项基准硬断言全过**。计划见
> [research/phase-4/PLAN.md](research/phase-4/PLAN.md)。

#### 附：0.5 的逐语言取舍（完整数据见该提交正文）

- **阶段四批次 0.5：14 份语法定义 —— 「认得 60 种、着色的只有 31 种」收窄到「45 种」**

  **一句话结论**：`langs.rs` 里那 15 个「扩展名认得、却回落纯文本」的语言补了
  **14** 份定义（`DISTINCT_LANGUAGES` **31 → 45**），`Assembly` **刻意不补**；
  每份新定义都带一条「它真的会被着色」的定点断言；三条造红实验验过会红。

  #### 补了哪 14 个，以及 `Assembly` 为什么不补

  | 组 | 语言 |
  |---|---|
  | 函数式 | **Haskell** / **Elixir** / **Erlang** / **Clojure** |
  | 科学计算 | **Nim** / **Julia** / **R** / **Fortran** / **MATLAB** / **Ada** |
  | 排版 / 接口描述 | **LaTeX** / **VimScript** / **Protobuf** / **GraphQL** |

  **`Assembly` 留在纯文本，这是有意的**。本项目的着色判据是「标识符 → 关键字表
  二分查找」（`syntax::lookup`），而汇编的**助记符不是关键字**：`mov` / `xor` /
  `ldr` / `b.eq` 这类助记符有几百条，且随 SSE / AVX / AVX-512 / NEON / SVE 继续
  增长 —— 那是一条**枚举不完**的表。更糟的是寄存器名（`al` / `ax` / `eax` / `rax`）
  在两个字面上就与普通标识符无从区分，塞进关键字表等于「两个字母的常用词全部染色」。
  错色的代价高于不着色（`syntax` 模块文档的短板一节），所以**不做**「看起来支持、
  实际只染注释」的定义。这张表**只做了** `;` / `#` 注释与 `.text` 这类指示符——
  而那点价值不值得它在文档里占一行「已支持」。理由写在 `langs.rs` 的
  `definition()` 末尾那一支的长注释里，并由单测 `assembly_stays_plain_on_purpose` 钉住。

  #### 每个语言的独有坑与处置

  | 语言 | 独有坑 | 怎么处理 |
  |---|---|---|
  | **VimScript** | `"` 是**行注释**，不是字符串（整个批次最反直觉的一格） | `"` 进 `extend` 表的 **COMMENT** 格 + `line_comment: b"\""`；字符串**只用单引号**（`'…'`，`escape: false`，因为 Vim 用 `''` 转义）。已知缺口：Vim9 的 `echo "str"` 不着字符串色 |
  | **Fortran** | **大小写不敏感**的语言 | 先核实判据：`scan.rs` 的 `classify_ident` → `is_keyword` → `syntax::lookup` 用的是 `k.as_bytes().cmp(ident)`，**大小写敏感**。于是**双表**（每个关键字与类型名各放小写与大写，82 → 164 项）。**不改扫描器的通用行为**（那会让 C/Rust 的 `Let` 变成关键字）。已知缺口：`If` 这种混合大小写不着色 |
  | **Ada** | 同上：大小写不敏感 | 同 Fortran 的双表处置；另有 `'` 的第三种用法（属性引用 `Integer'Image`）走字符字面量，与 Haskell 的 `foldl'` 同一取舍 |
  | **Haskell** | `{- -}` **嵌套**块注释 | **按「不嵌套」实现**（`ContextDef::simple`，遇到第一个 `-}` 就结束），注释里**明确标注这是已知偏差** —— 与 README「Rust 块注释三层以上」同一类降级，不假装支持。`--` 与 `{-` 共享 `-` / `{` 首字节 |
  | **Julia** | `#= =#` **可嵌套**块注释 | 同 Haskell，如实降级；另外 `"""` 多行字符串走**已有的** `three_quote_context` 通用机制（判据是「这一处的三连定界符恰好是某个上下文的结束串」），**不需要**为 Julia 写专属分支 |
  | **Clojure** | `;` 行注释、`#_` 丢弃形式、`-` 是标识符字符 | `-` 进 `extend` 表当 **ID**，并进 `ident_extra: b"-?!*+<>="`（前者管行首、后者管标识符中间，两处都要）；`#_` **不处理**（`meta` 是单字节点亮，点亮 `#` 会把 `#(...)` / `#{}` / `#""` 这些**正常代码**全染成 Meta）。代价：`-1` 不着数字色 |
  | **Nim** | `#` 行注释、`#[ ]#` 块注释、缩进语言 | `#` 靠 `scan_comment` 看第二字节区分行/块；缩进不进结构色（那是排版信息，不是词法）。`must_include: b"#]"` —— `]` 是关闭串首字节，**漏了它就让 `]#` 那一行被预筛跳过** |
  | **R** | `#` 行注释、`<-` 赋值、`-` **不是**标识符字符 | `-` **不进** `ident_extra`（`a-b` 是减法）；`-` 也不点亮数字色 → 负数 `-1` 不着色。取舍是「宁可负数不着色，也不让 `a-b` 被吃成一个标识符」。另：`.` 是 R 的合法标识符字符，但不加进 `ident_extra`（`data.frame` 会被切成两个标识符、两者都不是关键字 → 不着色，但**不会错色**） |
  | **LaTeX** | `%` 行注释、`\` 命令前缀、`$...$` 数学模式 | `%` 真行注释；`\` 走 **META**（`scan_meta` 会连 `\begin` 的 `begin` 一起点亮，所以 `\documentclass` 是 Meta、`{article}` 里的 `article` 走 types 表）；**`$...$` 不染色** —— 要染就得开跨行上下文，而美元符号在正文里太常见（价格、`\$` 转义、两份独立的 `$` 隔着整段文字），那是大面积错色。`must_include: b"%\\{"` |
  | **Erlang** | `%` 行注释、`'atom'` 单引号、`->` 运算符 | `%` 真行注释；`'atom'` 按**字符串色**（视觉上同类）；`->` **不着色** —— `Extend::OPERATOR` 是逐字节的，点亮 `>` 会把 `->` / `=<` / `>=` 全染出来，噪声大于信息。`%` 只挂 `extend` 的 COMMENT 格、**不进** `meta_prefixes`（否则 `scan_comment` 的「仅行首」规则会把行中的 `%` 拦掉） |
  | **MATLAB** | `'` 既是字符串定界符又是转置 | **按字符串处理**并注明取舍：`A'` 会从 `'` 到行尾都是字符串色。理由：字符串与转置出现频率同量级，而「不认 `'`」等于没做 MATLAB；精确判据需要「前一个 token 是什么」，`Extend` 表没有这个能力 |
  | **Protobuf** | `//` + `/* */`、标量类型名 | 与 C 系同形（`c_like_extend!`）；`int32` / `string` / `bytes` 这些进 **types** 表（它们是内建类型名，不是关键字） |
  | **GraphQL** | `#` 行注释、`"""` 块字符串 | `#` 真行注释；`"""` 走三引号上下文；`call_style: None`（字段后面没有 `(`，为指令参数开函数名着色不值得） |
  | **Elixir** | `#` 注释、`@` 模块属性、atom `:ok` | `#` 真行注释；`@moduledoc` 走 META；atom **不着色**（`:` 还用于关键字列表与类型标注，点亮会把一大堆标点染成 Meta） |

  #### `DISTINCT_LANGUAGES` 31 → 45，以及文档那一侧

  | 文件 | 改动 |
  |---|---|
  | `crates/highlight/src/langs.rs` | 14 张关键字/类型表 + 14 份 `lang!` 定义 + `ALL_DEFINITIONS` 追加（**不含 `DEF_PLAIN`**）+ `definition()` 逐条派发；`DISTINCT_LANGUAGES = 45`；`Assembly` 那一支的长注释写清「为什么不做」 |
  | `crates/highlight/src/tests.rs` | **新 3 条测试**（见下）；`every_definition_is_well_formed` 第 ③ 条的注释改成与实现同形的说法 |
  | `crates/highlight/src/syntax.rs` | `Definition::must_include` 的文档从「opener/closer 的**首字节**的超集」改成「**任一字节**的超集」并写明为什么（见下面的「一次判据自查」）；上下文编号那节的数从 32/31 改成 46/45 |
  | `crates/highlight/src/lib.rs` | 模块地图里的「26 种」→「45 种」 |
  | `README.md` | 「31 份声明式定义」×3 → **45**（含目录树那张图）；「认得 60 种，着色的只有 31 种」→ **45 种**；能力表里「17 个变体回落纯文本 ❌」→「**4 个**变体回落纯文本 ❌（部分刻意）」，并把 14 个已补齐的列出来 |
  | `CHANGELOG.md` | 本条目；P8/P9 两处历史数字**保留**（它们是当时的真实数）并就地标注「批次 0.5 后是 45」 |
  | `research/phase-2/RESULTS.md` | §11.12 第 2 条的「31 种语言口径」加了一段「批次 0.5 再更正」，而不是把历史数抹掉 |
  | `crates/shell/src/cli.rs` | `UNIMPLEMENTED_FEATURES` 里的「17 个变体回落纯文本」→「**4 个**变体回落纯文本」（`--help` 那一节从常量渲染，改这一处即可） |

  #### 新增的 3 条测试（各有一条造红记录）

  | 测试 | 它守什么 | 造红实验 |
  |---|---|---|
  | `every_new_language_actually_gets_coloured` | 14 份定义**每份都真的产出颜色**：①整段至少一处非 `Default`；②逐语言定点断言最独有的那一格（VimScript 的 `"` 是 `Comment`、Fortran/Ada 的**大写**关键字、MATLAB 的 `'` 是 `String`、LaTeX 的 `\` 是 `Meta`） | 把 `DEF_VIMSCRIPT` 的 `keywords` 改成 `KW_NONE` → **红**（`vim: 第 1 行第 0 个字节是 let，期望 Keyword 得到 Default`）；把 `KW_FORTRAN` 的**大写**那一半删掉 → **红**（`fortran: 第 1 行第 0 个字节是 大写 PROGRAM，期望 Keyword 得到 Default`） |
  | `assembly_stays_plain_on_purpose` | `Assembly` **仍然**回落 `DEF_PLAIN` 且 `is_noop()` 为真；反向断言 14 个新定义的 `is_noop()` **为假**（否则「补了」只是文档里的说法） | 给 `L::Assembly` 接上任何一份定义 → 红 |
  | `new_languages_agree_between_inline_and_separate_scan` | 14 份新定义**全部**参与「批量扫 vs 逐行扫」的对拍（既有的那条只列了 8 个语言）；跨行上下文（`{- -}` / `#[ ]#` / `#= =#` / `"""`）最容易在单独扫一行时把状态丢掉 | 把 Julia 的 `#=` 上下文换成 `ContextDef::simple` 之外的东西（或删掉 `opens`）→ 状态对不上 |

  > **为什么既有测试没覆盖「会不会着色」**：`every_definition_is_well_formed` 只看
  > **表的结构**（排序、占位、`must_include`、定界符接得上），它对着的是一张表、
  > 而不是「扫描一行会出颜色」。于是在本批次之前，把 `keywords` 清空成 `KW_NONE`
  > 也能让全部测试绿 —— 一份「有定义但永远不着色」的条目与 `DEF_PLAIN` 在**屏幕上
  > 是同一件事**，而这正是最容易交付的假货（14 份表全写对、派发全接上，却因为
  > `extend` 表漏点一格而一个颜色都不出）。

  #### 一次判据自查：`must_include` 的「首字节」说法是错的

  任务书与 `syntax.rs` 的文档都说 `must_include` 应是「opener/closer 的**首字节**
  的超集」。写这 14 份定义时按这条**实测**了一遍，结论是它**不成立也不该成立**：

  ```text
  rust: 上下文串 [42, 47]（= "*/"）的**首字节** '*' 不在 must_include [47] 里
  ```

  Rust 的 `must_include` 是 `b"/"`，而块注释的结束串 `*/` 首字节是 `*` —— 把
  「首字节」写成断言会让**既有且正确**的 Rust 定义变红。真正成立的是**「任一字节」**：
  预筛问的是「这一行有没有字节落在集合里」（`has_any_trigger` 第 1 条），所以只要
  每个串含有集合里的一个字节，「这一行不含任何集合字节 ⇒ 它不含任何串」就成立 ——
  两个方向同样安全。而「首字节超集」这条更强的规则会逼出一堆没人需要的字符
  （Nim 的 `]`、Julia 的 `=`、Lua 的 `[` `]` 全塞进集合 = 预筛几乎失效）。

  > 实际处置：**判据按实现（任一字节）写**，`syntax.rs` 与 `tests.rs` 的注释同步
  > 改成「任一字节」并写清理由；`every_definition_is_well_formed` 的第 ③ 条**不改
  > 语义**（它本来就是「任一字节」），只把那段自相矛盾的注释改准。
  > 没有为了让测试变绿而放宽任何既有断言 —— 这一条是**注释与文档**在描述一个
  > 比代码更强的规则，改的是描述。

  #### 实测输出

  ```text
  $ cargo build --release
  Finished `release` profile [optimized] target(s) in ...        ← 零警告
  $ cargo test -p projectdocs-highlight
  test result: ok. 117 passed; 0 failed
  $ cargo test -p projectdocs-conformance
  test result: ok. 7 passed; 0 failed        （docs）
  test result: ok. 7 passed; 0 failed        （alignment）
  ```

- **阶段四批次 0.6：Log / Csv 两份语法定义 —— 「认得 60 种、着色的 45 种」收窄到「47 种」**

  **一句话结论**：`langs.rs` 里那句 `L::PlainText | L::Log | L::Csv => &DEF_PLAIN` 把两个
  **点名的真需求**回落成纯文本，现在拆成三支；`DISTINCT_LANGUAGES` **45 → 47**，
  **回落纯文本的变体从 17 个降到 15 个**。两份定义各自带一条「定点断言」测试，
  两处造红实验都验过会红。

  > **SPEC §1.4 把「看大日志 / 数据文件 —— 1–50 GB 日志、CSV、JSON 转储」列为高权重
  > 使用场景**，而 `.log` / `.csv` 打开时一个字节都不着色。这不是「冷门语言补全」，
  > 是需求清单上的活。

  #### 两份定义各自染什么，以及**明确不做什么**

  | | `DEF_LOG`（日志） | `DEF_CSV`（CSV / TSV） |
  |---|---|---|
  | **染** | 行首时间戳（`[2026-11-25T10:30:01Z]` 的 `[` + 日期段）→ `Style::Meta`；级别词 `ERROR` / `WARN` / `WARNING` / `INFO` / `DEBUG` / `TRACE` / `FATAL` / `PANIC` → `Style::Keyword` | `"…"` 引号字段（含 RFC 4180 的 `""` 转义）→ `Style::String` |
  | **不染（+ 理由）** | **`key=value` 的键值分色**：`Extend` 表按首字节派发，拿不到「前一个字符」；要做得改扫描器加热路径分支，而日志里 `a=b` 常是叙述的一部分，误染比不染更糟。**JSON 内嵌高亮**：需要二级扫描器。**多行堆栈的缩进识别**：那是跨行状态，本定义刻意不登记任何上下文 | **分隔符 `,` / `;` / `\t`**：`Extend::NONE` 不给色，要分色得逐字节判 —— 热路径上最贵的一条，而收益只是「标点变个颜色」。**数字不着色**（`numbers: false`）：见下。**表头加粗 / 列对齐 / 数字右对齐**：那是**渲染**的事，不是高亮的事 |

  **为什么时间戳走 `meta` 而不是 `numbers`**（这是个判断，写清依据）：① `scan_default`
  的数字分支吃 `[0-9A-Za-z_.]`，会在 `2026-11-25` 的 `-` 处**断开** → 只会得到「`2026` 亮、
  `-11` 是正文、`25` 又亮」的半截颜色；② 就算不断开，`2026-11-25` 也会被当成「日期段 +
  钟点」四段分别判定；③ `Style::Number` 是浅绿，与正文里的 `port=8080` 同色 —— 那正好
  分不出「哪段是时间戳」。而 `Style::Meta` 的语义就是「元信息」，主题里是蓝紫色。

  **为什么 CSV 的数字不着色**（`numbers: false` 是一个**决定**，不是遗漏）：`scan_default`
  的数字分支吃 `[0-9A-Za-z_.]`，而 CSV 的未加引号字段恰好就是这个形状 —— 结果是
  **整个字段被染成一个巨大数字色块**（`2026-11-25`、`1.5.3` 都是）。CSV 的每一格都是数据，
  `Style::Number` 在 CSV 里**不表示任何结构**。用户要的是「哪一格被引号包起来（于是里面的
  逗号不是分隔符）」，那正是引号分色给出的信息。单测 `log_and_csv_actually_get_coloured`
  末尾有一条反向断言把这个决定钉住（`41,42,43` 必须**一个颜色都不出**）。

  #### `must_include` 为什么是空集（先读断言，不是先跑测试）

  `Definition::must_include` 的语义是「**开/关任何跨行上下文**时必须出现的字符」。
  两份定义都**没有**跨行上下文（`contexts: CTX_NONE`），于是空集是**字面意义上的正确答案**
  （`DEF_PLAIN` 自己也是空集）。先核过三处断言，确认空集不会让它们红：

  - `every_definition_is_well_formed` 第 ③④ 条对 `contexts.iter().skip(1)` 与 `block_comment`
    逐个**遍历** —— 两者都空，循环体一次都不进；
  - 另两处 `is_empty()` 只判空，不要求非空；
  - `has_any_trigger` 遇空集时第 1 条恒为假 → 判据退化成「只看 `extend` 表」，对本定义
    正好是想要的（含字母/含 `[`/含 `"` 的行都会被扫）。

  #### `DISTINCT_LANGUAGES` 45 → 47，以及文档那一侧

  | 文件 | 改动 |
  |---|---|
  | `crates/highlight/src/langs.rs` | 新增 `KW_LOG` / `DEF_LOG` / `QUOTES_CSV` / `DEF_CSV`；`definition()` 里那一行拆成 `L::PlainText` / `L::Log` / `L::Csv` 三支；`ALL_DEFINITIONS` 追加两条（**不含 `DEF_PLAIN`**）；`DISTINCT_LANGUAGES = 47`；模块文档的「45 种」→「47」 |
  | `crates/highlight/src/tests.rs` | 新增 `log_and_csv_actually_get_coloured`（6 格定点断言 + 2 条反向断言）；`assembly_stays_plain_on_purpose` 里「`Log`/`Csv` 仍回落纯文本」那一段改成「它们已补、`is_noop()` 必须为假」 |
  | `README.md` | 「45 份声明式定义」×3 → **47**（含目录树）；「认得 60 种，着色的 45 种」→ **47 种**（剩下 15 → **13** 个：11 借表 + **2** 回落）；「4 个变体回落纯文本」×2 → **「2 个变体回落纯文本」**（去掉 Log / Csv，只留 Assembly / PlainText） |
  | `CHANGELOG.md` | 本条目 |
  | `crates/shell/src/cli.rs` | `UNIMPLEMENTED_FEATURES` 里的「4 个变体回落纯文本」→「**2 个**变体回落纯文本」。**口径说明见下面那张对账表**：本条的真实起点是 **17 → 15**（任务书的口径），而 README / `--help` 上一批次把它记成了「4 个」—— 两者数的是不同的集合，都在下面核清了 |
  | `research/phase-2/RESULTS.md` | §11.12 第 2 条追加「阶段四批次 0.6 再更正」：45 → 47，回落纯文本只剩 2 个 |
  | `crates/conformance/tests/docs.rs` | **未改** —— `the_definition_count_matches_what_the_docs_claim` 直接对拍 `static DEF_*` 个数与文档里的数，改完文档后自然绿（这是它该有的行为） |

  > **一次口径对账（写进这里，免得下一个读数的人再纠一遍）**：这个数有三个不同的
  > 分母，都对、但不是同一个数 ——
  >
  > | 数 | 含义 | 起点 | 终点 |
  > |---|---|---|---|
  > | **17 → 15** | `Lang` 里「落 `DEF_PLAIN`」的**全部变体**（任务书与 `2e86854` 时的 `--help` 用的口径）= 15 个没定义的语言 + `Assembly` + `Log` + `Csv` + `PlainText` | **17** | **15**（减去 Log + Csv）|
  > | **4 → 2** | 上面这 17 个里**除 15 个语言之外**的那几行（README / `--help` 上一批次按这个数写）= `Assembly` / `Log` / `Csv` / `PlainText` | **4** | **2**（`Assembly` / `PlainText`）|
  > | **45 → 47** | 真实**定义**数 = `DISTINCT_LANGUAGES` = `static DEF_*` 去掉 `DEF_PLAIN` | **45** | **47** |
  >
  > **核对（从代码数出来的，不是推的）**：`Lang` 有 **58** 个变体，
  > `definition()` 的派发覆盖 **56** 个（= **47 份独立定义 + 9 个借用**），
  > 落 `DEF_PLAIN` 的 **2** 个（`PlainText` / `Assembly`）；**47 + 9 + 2 = 58** ✅。
  > 本次把三处口径都改到位：定义数 45 → **47**，README / `--help` 的「4 个」→ **「2 个」**，
  > 任务书口径的 17 → **15**。顺带修掉 README 里两处过时数（「60 个变体」→ **58**、
  > 「11 个借用」→ **9** —— 这两个数在 `039c5c4` 之后就漂了，本次一并核正）。

  #### 造红实验（两处，实测数据）

  | 清空什么 | 结果 |
  |---|---|
  | `DEF_LOG` 的 `keywords: KW_LOG` → `KW_NONE` | **红**：`log: 第 0 行第 23 个字节是 \`ERROR\` 级别词，期望 Keyword 得到 Default` |
  | `DEF_CSV` 的 `quotes: QUOTES_CSV` → `&[]` | **红**：`csv: 这段数据**一个颜色都没出** —— 定义表写好了但 \`extend\` 表没接上` |

  两次都在改回后立刻转绿。

  #### 真实收益的实测（`--json --startuptime`，`.pdc-tmp/` 里的 80 行样本）

  > **任务书写的是「看 `language` 字段是不是从 `纯文本` 变成 `日志`」，实测**它本来就是
  > `日志` / `CSV`** —— `Lang::name()` 从 P8 起就给这两个变体正确的名字（`crates/text/src/
  > lang.rs:208-209`），状态栏的「语言」槽位一直是 `日志` / `CSV`。真正的差别在**着色**上，
  > 而 `--json` 没有「出了几个颜色区间」这个字段。所以用直接探针取证（`Engine::highlight_screen`
  > 对同一行取 `spans`）：

  ```text
  BEFORE（HEAD b613344 的 crate）:
    Log "[2026-11-25T10:30:01Z] ERROR failed" -> []
    Csv "1,\"a\"\"b\",\"x, y\""               -> []
  AFTER:
    Log "[2026-11-25T10:30:01Z] ERROR failed" -> [(0, 5, "meta"), (23, 28, "keyword")]
    Csv "1,\"a\"\"b\",\"x, y\""               -> [(2, 15, "string")]
  ```

  两份文件的 `--json` 输出（`language` / `tier` 两栏**前后相同**，如实记录）：

  | 文件 | 字段 | 改前 | 改后 |
  |---|---|---|---|
  | `sample.log` | `language` | `日志` | `日志`（**没变**，见上面的说明）|
  | `sample.log` | `tier` | `full` | `full` |
  | `sample.csv` | `language` | `CSV` | `CSV`（**没变**）|
  | `sample.csv` | `tier` | `full` | `full` |

  #### 一处**已知错色**，如实记录而不是悄悄修

  写这份定义时实测发现：`meta_at_line_start_only` **在 `extend` 派发路径上不生效** ——
  它只被 `scan_comment` 读（判「行内的 `#` 不是注释」），`scan_default` 的 `e.meta` 那一支
  **完全没看它**。既有定义早就在承受这个后果：

  ```text
  toml "[table]"     -> [(0, 6, meta)]                  ← 行首，对的
  toml "a = [1, 2]"  -> [(4, 6, meta), (8, 9, number)]  ← 行中的 `[` 也染了
  ini  "x = [1]"     -> [(4, 6, meta)]                  ← 同上
  ```

  于是日志正文里的 `[pid=42]` 也会拿到 Meta 色。**没有修**：修它要动扫描器（给 `e.meta`
  加一条 `start > 0` 的判据），而全部既有定义的行为与 `-Verify` 的高亮预算都要重新对拍 ——
  那是另一个批次的事，不该夹带在「补两份定义」里。单测
  `log_and_csv_actually_get_coloured` 把这个现状**钉成断言**（`(12, 16, meta)`），
  于是将来有人去修扫描器时会立刻看到它，并同步更新断言与注释。

  #### 实测输出

  ```text
  $ cargo build --release
  Finished `release` profile [optimized] target(s) in 30.81s        ← 零警告
  $ cargo test -p projectdocs-highlight
  test result: ok. 118 passed; 0 failed
  $ cargo test -p projectdocs-conformance
  test result: ok. 7 passed; 0 failed        （docs）
  test result: ok. 7 passed; 0 failed        （alignment）
  $ .\run.ps1 -Verify
  → 退出码 0（9 项硬断言全过，含 T3 45916 µs ≤ 120000 µs）
  ```

  **性能**：`highlight` 基准（一屏 26 行 ≤ 8 ms）**变绿**，没有变慢 —— Log 的关键字表走
  二分查找（8 项），CSV 的 `extend` 表**只有 `"` 一格**点亮，预筛对不含 `"` 的行整行跳过。

- **阶段四 0.3 / 0.4：文档对齐 + 7 条文档一致性测试**

  #### 先说清「落后」是什么形状

  `README.md` 的「已实现 vs 未实现」表在阶段三之后仍写着：多主题、`Tab` 插入制表符、
  Markdown 强调、Markdown 预览 / 大纲 / 折叠、文件树 / 快速打开 / 项目搜索、
  选区范围内搜索 —— **十条**「❌ 未实现」，而它们**全部**已由阶段三批次 0.2–0.5、
  2.1/2.2、3、4.1–4.4 交付。同一时期 `--help` 的「本阶段还没有的功能」一节列着
  多光标、**语法高亮**、**全文搜索与替换**、**Markdown 预览**、**文件树**、实时重载 ——
  六项里**四项**做完。

  > **为什么 `crates/conformance` 那七条测试没抓到**：它们问的是「主题有几套」
  > 「基准集合相同吗」，而这里的缺陷问的是「**你有没有说它有几套**」。
  > 同一类病，不同的形状 —— 而 `docs.rs` 里那条
  > `the_single_theme_shortfall_is_admitted_everywhere` 反过来**成了帮凶**：
  > 它要求三份文档都写「主题只有 1 套」，所以阶段三补到 5 套之后，**这条测试在阻止
  > 文档跟上代码**。它的正确处置是改判据（绑到 `Colours::ALL` 的表长上），不是改文档。

  #### 改了什么

  | 文件 | 改动 |
  |---|---|
  | `README.md` | 能力表整张重写（**53 行逐条对着代码核过**，含「批次 x.y」证据）；「能干什么 / 不能干什么」两个清单补全阶段三；快捷键表补上 `Ctrl+B` / `Ctrl+P` / `Ctrl+Shift+F` / `Ctrl+Shift+O` / `Ctrl+Shift+V` / `F6` / `Ctrl+Tab` / `Ctrl+W` / `Tab` / `Alt+R`；文档索引补 `RESULTS-1.3.md` / `RESULTS-2.2.md` / `phase-4/PLAN.md` |
  | `crates/shell/src/cli.rs` | 「还没有的功能」一节改成**从 `UNIMPLEMENTED_FEATURES` 常量渲染**（不再手写第二份）；键位表补全三节（编辑 / 搜索条 / 标签 / 项目与 Markdown） |
  | `SPEC.md` | §11 的「阶段二未达标」表里，FR-4.4 主题与 FR-5.1 强调两行**就地标注「阶段三已补」**（原文保留，因为它记录的是阶段二当时差在哪） |
  | `crates/conformance/tests/docs.rs` | `the_single_theme_shortfall_is_admitted_everywhere` → **`the_five_themes_are_admitted_everywhere`**：判据从「文档必须说只有 1 套」改成「代码 `Colours::ALL` 的表长 == 文档写的套数」 |
  | `crates/conformance/tests/alignment.rs` | **新文件，7 条测试** |

  #### 新增的 7 条测试（每条都造红验过）

  | 测试 | 它守什么 | 造红实验 |
  |---|---|---|
  | `readme_does_not_claim_delivered_features_are_missing` | README 标 ❌/⚠️ 的能力不得是阶段三交付总表里 ✅ 的 | 把「多主题」改回 ❌ → **红** |
  | `readme_does_not_contradict_itself` | 同一张表里不许「一项两行，一个 ✅ 一个 ❌」 | — |
  | `help_renders_the_unimplemented_list_from_the_constant` | `--help` 那一节必须由常量渲染（守**根因**，不守结果） | 把 `{unimplemented}` 换回手写文字 → **红** |
  | `every_help_missing_feature_is_documented_in_readme` | 常量 ⊆ README 的「不能干什么」 | 往常量里加一条 README 没有的 → **红** |
  | `help_never_lists_a_delivered_feature_as_missing` | 帮助里不得出现已交付的能力 | 往常量里加「语法高亮」 → **红** |
  | `readme_states_that_phase_three_is_delivered` | 「## 当前状态」必须提到阶段三已交付（它曾只写到阶段二） | — |
  | `readme_document_index_covers_every_research_report` | `research/phase-*/` 下每份 `RESULTS*.md` / `PLAN.md` 都在 README 索引里 | 删掉一行索引 → 红 |

  #### 三次「测试自己错了」的现场记录

  第一版四条测试红了，其中**三条是测试写错、一条是真文档缺陷** —— 都记在这里，因为
  它们的形状各不相同：

  1. **参照词拿错了**：测试把 README 的「多主题」拿去交付总表里找，而总表写的是
     「5 套主题 + 热切换」。同一件事两种措辞 → 测试自己红。修法：判据改成
     `(README 关键词, 总表关键词, 任务号)` 三元组，并用**任务号 + ✅ 同行**当锚点。
  2. **子串判据误报**：`HTML / XML 标签名着色` 含「标签」，而「标签」在别处指**标签栏**。
     修法：从禁用词表里删掉有歧义的「标签」——「一条会误红的断言，和一条永远不红的
     断言一样坏，它教人去忽略红色」。
  3. **取数范围错了**：数 `Colours::` 时只数了声明那一行（`pub const ALL: [Colours; 5] = [`），
     而元素在接下来的 5 行里 → 「声明 5 与列出 0 不一致」。判据对，取数范围错。
  4. **真缺陷**：`SPEC.md:599` 仍写「FR-4.4 主题：**只有 1 套**」。这一条是文档真的错了，
     已就地标注修订。

  #### 顺带发现的两条（未修，记入后续批次）

  - **`--json` 的 `t3_us` 字段恒为 0**：`main.rs:1674` 在 `TRACE_INPUT_READY` 打点
    （`:1837`）**之前**取值。人读报告读的是 `trace`，所以只有 `--json` 的消费者被骗到
    —— 而没有任何测试消费这个字段。归入批次 0.1。
  - **`--quickopen-probe` 的固定查询 `f1` 在真实源码树上恒 0 命中**，于是「3 字符出候选
    < 100 ms」那条验收永远在测 0 命中 —— 与阶段二 `search` 的 `needle` 假断言同一个错误。
    归入批次 0.2。


### 新增

- **P9：阶段二验收 + 四份文档同步 —— 866 个测试、13 个基准一把跑完（SPEC §11 / §13）**

  #### 修掉一个真 bug：`gen` 在「行宽 > 1 MiB」时死循环

  `benches/src/bin/gen.rs` 的 `lines_per_chunk = (1 << 20) / line.len()` 在行宽大于
  1 MiB 时整除为 **0** → `chunk` 为空 → `while written + 0 <= bytes` 永不前进。
  `run.ps1 -Bench` 造「单行 100 MB」（`--line-width 209715200`）正好命中这个形状：
  P9 复跑时实测烧掉 **1424 秒 CPU**、产物 **0 字节**。修法是 `.max(1)`；
  修后同一命令 **1466 ms** 产出 104,857,600 字节 / 0 个换行。
  新增测试 `line_width_larger_than_one_mib_terminates`。

  > **为什么它藏了这么久**：所有单测的行宽都 ≤ 256，而唯一用「行宽 > 1 MiB」
   > 的调用点是 `run.ps1 -Bench` 里造 `tier --longline` 输入的那一行 —— 而 P7/P8
   > 的复跑都用 `-BenchOnly <部分>`。**「一把梭能跑完」这句话在 P9 之前没人验证过。**

  #### 新 crate：`crates/conformance/`（**文档一致性测试**，零依赖）

  没有 lib，只有 `tests/`。它读 README / SPEC / `run.ps1` / `benches/Cargo.toml`
  并断言其中的集合与计数与代码一致 —— 因为「加一个基准」要改四处，而
  **没有任何东西在读它们**。

  | 测试 | 断言什么 |
  |---|---|
  | `run_ps1_runs_exactly_the_bins_that_exist` | `benches/Cargo.toml` 的 `[[bin]]` == `run.ps1` 的 `$all`（少一个 = 那个基准永远不跑） |
  | `every_bench_has_a_published_question` | 每个 bin 都在 `$questions` 表里（SPEC §13 首句的可执行形式） |
  | `the_latest_bench_report_covers_every_bin` | 最近一次 `-Bench` 的结果覆盖全部 13 个 bin |
  | `the_definition_count_matches_what_the_docs_claim` | 表数 == `DISTINCT_LANGUAGES` == 文档里写的数 |
  | `the_single_theme_shortfall_is_admitted_everywhere` | 三份文档都写明「主题只有 1 套」 |
  | `regex_search_is_documented_as_unimplemented` | `RegexUnsupported` 存在，三份文档都提正则 |
  | `diff_exit_code_is_three_everywhere` | README 退出码表与 `cli.rs` 的 `EXIT_UNSUPPORTED` 一致 |

  #### `run.ps1 -Verify`（新开关）

  一条命令跑完「提交前自查」：① `cargo build --release` 且**零警告**；
  ② `cargo test --workspace`；③ 7 项基准硬断言（`keystroke`×2 / `highlight` /
  `save` / `search`×2 / `scroll`）。任何一步失败以非零退出码停下。
  不跑 `tb2`（20–30 秒）与 `bw`（受页缓存影响，不适合当红/绿判据）。

  #### 文档同步

  - **README**：顶部改成「阶段二已交付」+ 能干什么/不能干什么两个清单 + 阶段二实测表；
    能力表逐行核对（补上 Markdown 强调、HTML 标签名、15 个语言变体、多主题、自动换行、
    `Tab`、IME 等 9 行未实现项）；快捷键表补全（鼠标、关窗面板、编辑键位）；
    截图区补 `p4-edit-smoke.png` / `p4-edit-readonly.png`；文档索引补 `phase-2/RESULTS.md`。
  - **SPEC**：§11 阶段二的成果行补实测；§13 从 9 行补到 **13 行**（新增
    `keystroke` / `save` / `search` / `highlight` 各回答什么问题 + 实测值）；
    §1.3、§3.1（NFR-1.5）、§6.2、§8.2、§8.3 就地标注「已验证 / 未达标」。
    **没有下调任何目标值**（唯一的口径问题——`search` 的 `needle` 无命中——写在 §13 的注里）。
  - **RESULTS.md**：头部从「进行中」改成「已交付」，新增 §11–§14
    （验收总表 / 偏差逐条归因 / 诚实性抽查 10 条 / 复跑命令）。

- **P8：语法高亮 —— 1 GiB 文件一屏 45 µs，31 种语言的「结构色」（SPEC §8.1·8.2·8.3 / FR-4.1·4.2·4.5 / FR-5.1 / NFR-1.6 / NFR-4.1）**

  > **批次 0.5 后是 45 种**：本条的 31 是 P8 交付时的真实数字，保留不改；
  > 14 份新定义见本节顶部的「阶段四批次 0.5」条目。

  #### 新 crate：`crates/highlight/`（纯 Rust，零 C 依赖，零启动成本）

  排版层（`crates/text`）**一行都没改**：颜色是旁路数据，`RenderedLine::units`
  与列数逐字节不变（SPEC §7.2「颜色与字形位置分离」）。

  | 模块 | 内容 |
  |---|---|
  | `syntax.rs` | `Style`（10 种）、`StyleBits`（每字节 4 bit 的位图）、`Context`（**1 字节**的状态）、`Definition`（声明式语法表） |
  | `langs.rs` | **31 份** `&'static Definition`（关键词/类型表自动排序后二分）—— 批次 0.5 后是 **45 份** |
  | `state.rs` | `LineState`（1 字节、`Copy + Eq`）、`Checkpoints`（每 256 行一个）、`plan()`（回扫 ≤ 256 行，超了就降级） |
  | `scan.rs` | 逐行状态机：上下文优先 → Markdown 前缀 → **必含字符预筛** → 主循环 |
  | `spans.rs` | 区间合并（`Run`）、`draw_calls()`（可断言的绘制次数） |
  | `attach.rs` | 码元 → 字节映射（**重放 `layout_line` 的解码**，所以 Tab/CJK/emoji 都不错位） |
  | `budget.rs` | 每行 500 µs 预算、`Degrades`（`⏱N` 状态栏后缀） |
  | `tier.rs` | 四档 Profile（`Full` / `Viewport` / `Structural` / `Plain`） |
  | `theme.rs` | 一套深色主题（VS Code Dark+ 配色，`COLORREF`） |

  #### 实测（`cargo run --release --bin highlight -- --path <文件>`）

  | 文件 | 大小 | 一屏 26 行 p50 | 回扫 256 行 | 每行调用次数 |
  |---|---|---|---|---|
  | `crates/highlight/src/scan.rs` | 37 KB | **46 µs** | 79 µs | 1（整段文档注释） |
  | 同一文件 × 200 | 7.4 MB | **53 µs** | 83 µs | 1 |
  | 混合代码（`demo.rs`） | 446 B | **20 µs** | 0 µs | 3 |
  | 同一文件 × 200 | 89 KB | **43 µs** | 60 µs | 3 |
  | 同一文件 × 1.5M | **1 GiB** | **45 µs** | 72 µs | 3 |

  **成本与文件大小无关**（446 B 与 1 GiB 都是 20–45 µs）—— 那是稀疏检查点 +
  回扫上限的直接结果。硬断言「一屏 ≤ 8 ms」（与滚动帧同一预算）写在基准里。

  | 档位 | 一屏 | 着色的行 |
  |---|---|---|
  | `Full` | 20 µs | 26 / 26 |
  | `Viewport` | 19 µs | 26 / 26 |
  | `Structural` | 20 µs | 26 / 26（**仅**结构色） |
  | `Plain` | 0 µs | 0（一次都不进状态机） |

  **必含字符预筛**：一屏 26 行 **38 ns**，同一批行走状态机 **2284 ns**
  —— **60 倍**差异（SPEC §8.1 要求「约 65% 节省」，实测远超）。

  #### 绘制（`crates/shell/src/view.rs`）

  - `Frame` 增加 `colours: &[Spans]`（与 `rows` 平行，不改 `RenderedRow`）；
  - 正文段按颜色区间分次 `SetTextColor` + `ExtTextOutW`，**每段 x 用累加游标**
    （↔ 参见下面的 bug）；纯逻辑 `body_segments()` 单独单测，**不测 GDI**；
  - `Segment::x_offset` 恒为 0，真正的 x 在绘制循环里累加 —— 有测试钉住。

  #### 接线（`crates/shell/src/highlight_bridge.rs`，新）

  `highlight_rows()`：一次 128 KiB 读取 → 按行切（与排版用同一个 `for_each_line`）
  → `Engine::highlight_screen` → `AppState::colours`。**同步**（几十微秒，不值得
  开线程）；`WM_PAINT` 一次 IO 都不做。

  #### 测试（+107，751 → **858**）

  - `crates/highlight` **85 个**：C 块注释跨行、Rust **嵌套**块注释（两层正确、
    三层偏差被钉住）、Python 三引号、Markdown 围栏/标题/任务框/表格、
    HTML 注释；**每条都有「单行内开+关」的对拍**；检查点（跳 10000 行命中 9984、
    回扫 256 行结果一致、超 256 行**降级而不是扫全文件**，用读取次数断言）；
    超长行不着色但状态推进；500 µs 预算；四档差异；**定义表自检**。
  - `crates/shell` **13 个**：`body_segments_*`（覆盖整行/首尾相接/裁剪/不是逐字符）、
    `highlight_bridge`（注释跨行、非零 `block_start`、行数对齐、空屏）。

  #### 被测试抓到的真实 bug

  1. **`ExtTextOutW` 不会「接着上一段」画** —— 第一版每段都用 `text_x`，
     截图里 `pub` 显示成 `pD`、`Demo` 显示成 `DeDemot`（段段重叠）。改为
     每段画完累加像素宽（`GetTextExtentPoint32W`）。
  2. **预筛用了 `must_include` 而不是 `has_any_trigger`** —— Rust 的 `must_include`
     只有 `/`，于是 `let value = 42;` 整行被跳过、**关键字与数字全灰**。
  3. **4 张定义表漏了必须字符**：Lua 的 `]]`、HTML/XML 的 `-->`（`must_include`
     只有 `<`）、Batch/Makefile/CMake 声明了 `quotes` 却没在 `extend` 表标 QUOTE
     —— 由 `every_definition_is_well_formed` 一次性抓出；
  4. **6 张行内关键词表没排序**，而 `is_keyword` 是二分 —— `is_type(b"int")` 返回
     `false`（`int` 不着色）；44 张表已按 UTF-8 字节序重排并加断言。

  #### 已知短板（诚实清单）

  | 项 | 说明 |
  |---|---|
  | Rust 块注释**三层以上** | 提前一层结束（`Context` 只编码 2 层深，为了 1 字节 O(1)）；测试钉住 |
  | Markdown `**粗体**` / `*斜体*` | **未做**（要「成对标记」匹配机器）；标题/列表/引用/围栏/表格/任务框已做 |
  | HTML/XML 标签名 | **未做**（只着色属性字符串与注释） |
  | 9 种 `Lang` 回落纯文本 | Haskell/Elixir/Erlang/Clojure/Nim/Julia/R/LaTeX/Fortran/Matlab/Ada/VimScript/Protobuf/GraphQL/Assembly |
  | 借用别人的定义 | Scala/Groovy/Gradle→Java，Dart/Swift→TypeScript，ObjC→C，Dockerfile→Shell，Jsonc→Json，Scss→Css |
  | JSONC / SCSS 的注释 | 缺口（各自借用的定义不含它们特有的注释形式） |
  | 主题 | **只有 1 套**深色；切换与多主题（FR-4.4 的 5 套）是 P1 的活 |
  | 「结构色」不是完整语法 | 只做关键字/类型/字符串/注释/数字/函数名/元信息/标记/运算符九类 |

- **P7：三层搜索 + 替换 —— 1 GiB 里 1.7 ms 出首结果（SPEC §6.4 / FR-3.1·3.2·3.4·3.6 / NFR-1.7 / NFR-2.4）**

  #### 引擎（`crates/core/src/search.rs`，新；与 UI 无关）

  - **三层，成本各不相同，每层都能单独测**：

    | 层 | 入口 | 范围 | 实测 |
    |---|---|---|---|
    | 1（可见区） | `search_visible(doc, &pat, top, bottom)` | 视口几十行的字节区间（上限 `VISIBLE_CAP` = 1 MiB） | 几微秒 |
    | 2（光标附近） | `search_around(doc, &pat, caret)` | 光标向两侧各 `RING_RADIUS`（256 KiB） | 0.1 ms 量级 |
    | 3（全文件） | `Searcher`（迭代器）/ `SearchJob`（后台线程） | 全文件 | 1 GiB 首结果 **1.7 ms** |

    三层**共用同一条扫描通道**（同一个 `Matcher`、同一套边界判据）——「怎样算
    一处命中」只有一个答案，所以不会出现「屏幕上高亮了但跳过去没有」。

  - **绝不把文档读进内存**：`memchr::memmem` 要求 `&[u8]` 连续，而文档永远可能
    不连续（片段树 + 两个来源 + 滑动映射窗口）。做法是每次只拼**一个 1 MiB 窗口**
    （`WINDOW`），分配量恒定。1 GiB 扫描的 `bytes_scanned` 实测 = **1,073,741,824**
    （= 文件大小，说明没有重复扫）。
  - **跨段 / 跨窗口命中**：窗口起点向回退 `pattern.len() - 1` 字节，于是任何长度
    ≤ 模式长度的命中都完整落在某个窗口里；重复上报由 `reported_upto`（**本窗负责
    区间的起点**）挡掉。这一条被三次实测修正过（见 RESULTS §10.6）。
  - **流式 + 可取消**：`Arc<AtomicBool>`，每 1 MiB 检查一次（与 `index` 的
    4 MiB 同口径、更细）。取消后**保留已完成部分**并标记 `complete = false`。
    1 GiB 实测取消延迟 **0.51 ms**（预算 200 ms）。
  - **选项**：大小写（只折叠 ASCII —— 不做全 Unicode 折叠，理由写在
    `SearchOptions::case_sensitive` 的文档里）；全词在**字节层面**判边界
    （`is_word_byte`：只有 `[0-9A-Za-z]` 是词字符，CJK 的每个字节 ≥ 0x80，
    于是「汉字不构成词字符」按字节就判得出来，不必解析 UTF-8）。
  - **正则明确不支持**（FR-3.3 是 P1）：`Pattern::new` 只在**成对括号**或
    `\` + `d/w/s/b` 时拒绝，报 `PatternError::RegexUnsupported` + 位置。判据刻意
    保守 —— `1.5` / `file*` / `C:\Users\x` 这些普通文本**不得**被拦下。
  - **替换**：`replace_hits` 按 SPEC §6.4 的要求**从后往前**逐个 `Document::replace`
    （否则偏移会漂），全部命中记进**一个**事务、`end_edit()` 一次落树，并且先
    `break_undo_batch()` 再 `coalesce_next(CoalesceScope::Replacing)`。
    于是「替换全部」是**恰好一个**撤销单元 —— 按一次 `Ctrl+Z` 回到替换前的
    **全部**内容。为此给 `CoalesceScope` 加了第三个取值 `Replacing`。
  - **替换读量**：`ReplaceReport::bytes_read` 只 = 命中跨度之和。8 MiB 文档上
    替换 2 处读 **4 字节**（单测 `replacing_on_a_big_document_reads_only_the_hits`）。
  - **替换预览**（FR-3.6 的最小实现）：`preview_replace` 给「将替换 N 处」+
    前 K 处的前后片段（各截断到 `PREVIEW_SNIPPET_BYTES` = 80，UTF-8 边界对齐）。
    **全量 diff 不做**，如实标注在 `ReplacePreview::DIFF_NOTE`。
  - **后台任务** `SearchJob`：与 `save_worker::SaveJob` 同一个形状（`Arc<AtomicBool>`
    取消 + `Arc<Mutex<Vec<Hit>>>` 流式追加 + `AtomicU64` 进度）。`SearchSource`
    快照 = 片段序列 + `SegmentReader` + `Arc<Vec<u8>>`（修改缓冲拷贝）——
    代价是「自上次保存以来输入的字节数」，**不是文件大小**。
  - **`Document::add_read_at`（新）**：把修改缓冲的一段拷进调用方的切片。
    搜索的窗口读取要「就地填进一个复用缓冲」，而 `read_range_into` 的形态是
    「追加到 `Vec`」—— 前者省掉每窗的分配与补零。

  #### 交互（`crates/shell`）

  - **`crates/shell/src/search_panel.rs`（新，纯逻辑，零 Win32）**：键盘状态机
    （两个字段 + 两个选项）、**第三级模式拦截** `key_action`、文案（`title` /
    `status`）。抽出来是为了**能测** —— `key_ops` 里三层嵌套的 `match vk` 一条都测不了。
  - `Ctrl+F` 查找、`Ctrl+H` 替换，两条都**复用 `Ctrl+G` 输入条那条通道**
    （正文区顶部一行、自绘、零新窗口类）。
  - `Enter`/`F3` 下一处、`Shift+Enter`/`Shift+F3` 上一处；命中处用**选区**高亮
    （复用 `caret::Caret` 的选区与 `view` 的选区底色）+ `refollow` 滚动到可见。
  - `Alt+C` / `Alt+W` 切换大小写 / 全词；`Tab` 切字段；`Ctrl+Enter` 替换这处、
    `Alt+Enter` 全部替换。
  - 第 3 层在后台线程跑，主线程 `app::poll_search` 轮询，状态栏
    `搜索中 42% (1,234 处)`；`Esc` 先取消（保留已找到的命中），再按一次才关闭。
  - **空文档 / 无结果 / 模式非法** 三种都有明确状态栏文案（`Panel::status`）。
  - 全部输入走 `ScrollOp` 邮箱（新增 `OpenSearch` / `SearchChar` /
    `SearchBackspace` / `Search(Action)`）。`SearchChar` 与输入条的 `Char` 分成
    两个变体 —— 「字符进哪条通道」在类型上可见（P4b 分 `Char`/`TypeChar` 同理）。

  #### 基准（`benches/src/bin/search.rs`，新）

  - `--path --pattern --mode stream|sync|first --cancel-after-ms N
    --case-sensitive --whole-word`。
  - 报 `first_hit_us` / `complete_us` / `bytes_scanned` / `hits` / `cancel_us`。
  - 硬断言 `first_hit_us <= 1_000_000`（NFR-1.7）与 `cancel_us <= 200_000`，
    不满足返回非零退出码。已注册进 `run.ps1`（`-BenchOnly search`）。

  #### 测试（+67，684 → 751）

  core **+40**（259 → 299）：`search/tests.rs`。引擎逐字节对拍朴素 `windows()`
  参考实现（1–3 字节模式 × 3 组选项 × 窗口长度 1–7 × 随机内容 + 随机编辑），
  外加跨片段 / 跨真实 1 MiB 边界 / 全词边界 / 取消 / 替换撤销 / 预览。
  shell **+23**（189 → 212）：`search_panel/tests.rs`（22 条）+ `app::tests` 的第三级拦截接线。
  `benches` +4（`search` bin 的参数解析与 JSON 转义）。

  详见 [research/phase-2/RESULTS.md §10](research/phase-2/RESULTS.md)。

- **P6：另存为 + 未保存确认 + 崩溃备份 —— 把「保存」这件事收尾（FR-2.8 / NFR-2.1 / NFR-3.5）**

  #### 另存为（`Ctrl+Shift+S`）
  - **`crates/shell/src/savedialog.rs`（新）**：系统「另存为」对话框（`GetSaveFileNameW`，
    `comdlg32`）。**只在按键路径上调用** —— `Document::open` / `run_window` 一次都不引用
    它，所以启动耗时分毫未变（本页「实测」一节的基准为证）。
    `OFN_NOCHANGEDIR` 是必须的：不加它，对话框会改进程的当前目录，之后所有相对路径都错。
  - **`core::save::save_as(doc, target, …)`（新）**与 **`cross_volume_strategy`**：另存到
    别的文件/别的目录时**等长档一律升级成全量档**（原位写会按偏移覆盖目标里无关的字节，
    留下一份「前半新后半旧」的拼接品）；另存到别的卷时打上 `rewrite-cross-volume`
    诊断档（临时文件永远写在目标同目录，所以跨卷的真正含义是「字节来源与去向不同卷」）。
  - 另存成功后：`Document::path()` **变成新路径**（状态栏文件名、标题栏、下次 `Ctrl+S`
    全部跟随），`mark_saved()`，**撤销栈清空** —— 撤销的逆操作引用旧文件的字节区间，
    换文件后让用户撤销就是让他把文档改成读不出来或读错的东西。
    `Ctrl+S` 仍然**保留**撤销栈（需求原文）。
  - `--save-as <路径>`（**隐藏**，不进 `--help`）：不弹对话框，走**同一条**保存路径
    （`app::begin_save_to` → `SaveJob::spawn_to` → `core::save::save_snapshot`）。
    给截图验收与自动化用。
  - 用户取消 → **什么都不做**，文档仍 dirty（`savedialog::Outcome::Cancelled` 不带路径，
    在类型上就没有可写入的目标）。

  #### 未保存确认（`WM_CLOSE`）
  - **`crates/shell/src/close.rs`（新）**：可单测的 `CloseDecision` ——
    `CloseContext`（dirty / saving / asking / has_doc / force_quit）→ `Action`
    （`Quit{backup}` / `Ask` / `SaveThenQuit` / `Ignore`），以及保存结束之后的
    `decide_after_save(ok, cancelled, edited_during)`。**一行 Win32 都没有**，三个分支
    在 `close/tests.rs` 里逐个钉住。
  - **交互方案：正文区三选一面板**（`S 保存并退出 / N 不保存退出 / Esc 取消`），
    复用 `Ctrl+G` 输入条那条已有的绘制通道 —— 不新建窗口类、不跑嵌套消息循环。
    被否决的方案：自绘模态子窗口（等于自己再写半个 GUI 框架，且 `WM_CLOSE` 里跑
    嵌套循环是「关不掉窗口」那类 bug 的温床）、系统 `MessageBoxW`（不是自绘、
    自带嵌套循环）。
  - **保存失败不退出**：`decide_after_save` 返回 `Stay`，面板重新出现，状态栏报因。
    保存期间又敲了字（`edited_during`）同样不退出 —— 磁盘上的是快照，屏幕上有新内容。
  - 保存进行中关窗 → 挂在那个已在跑的保存上（`SaveThenQuit`），不弹第二个面板。
  - `--quit-without-save`（进 `--help` 的「其他」一节，**写明风险**）：关窗不问，
    直接退出，**但仍然写崩溃备份**。

  #### NFR-2.1 崩溃不丢数据
  - **`crates/shell/src/recovery.rs`（新）**：备份写到
    `%LOCALAPPDATA%\ProjectDocs\backup\`（回退 `%APPDATA%` → `%TEMP%` → 仓库
    `.pdc-tmp/`）。文件名 `<原文件名>.<路径哈希>.<yyyymmdd-hhmmss>.<pid>.pdcbak` ——
    原文件名给人看、路径哈希区分同名不同目录的文件、时间戳允许多份、pid 防同秒互撞。
    路径哈希用 FNV-1a 而不是 `DefaultHasher`（后者跨 Rust 版本不保证稳定，换工具链
    就等于放弃所有旧备份）。
  - **什么时候清理**（三条，**没有一条是「到期自动删」**）：
    ① 保存成功后删掉该文件的全部备份；② 写新备份时删掉同一文件更早的备份（只留最新）；
    ③ 手动删那个目录。[`STALE_DAYS`] 天之前的备份**不再提示**但**不删**。
  - **发现与提示**：打开文件后（**首帧提交之后**，D:/ 启动路径零新增 IO）查一次
    `recovery::find_for`，有就提示「发现 … 在 <时间> 的未保存备份（<大小>），是否恢复？
    打开备份：<完整路径>」。恢复动作 = **打开备份文件**（需求允许的最小实现）。

  #### 脏标记 / 标题栏
  - 标题栏 `* ProjectDocs — <路径>`（`*` 在最前面：任务栏缩略图会截掉后半段），
    保存后去掉。撤销回到保存点时 `is_dirty()` 变 false，标题栏跟着去 `*`（加测试）。
  - 状态栏的「已修改」标记复用 `save_status` 那个既有槽位（`view.rs` 八段状态栏的
    既有测试继续绿，一个字节都没动）。

  #### 测试
  - core：+10（另存到新路径/另一目录/覆盖已存在文件/跨卷判据/撤销栈清空/
    失败保持 dirty/path 跟随）。
  - shell：+29（关窗决策 17 条、崩溃备份 12 条、另存为后台路径 4 条、脏标记 4 条、
    参数 3 条、对话框 4 条 —— 其中若干条合并在同一文件里）。
  - 总测试数 **645 → 684**，全绿。

- **P5：保存 —— 分层策略 + 原子替换（SPEC §6.3 / FR-2.7 / NFR-2.2）**

  改动能写回文件了。`Ctrl+S` 保存；三种策略由**判据**选出，并明确报出用了哪一档：

  | 档 | 判据 | 做法 | 1 GiB 实测 |
  |---|---|---|---|
  | `in-place` | 文档长度 == 文件长度，且每片 `Original` 的**平移量为 0** | 写前日志（可选）+ 原位写，只写改动字节 | 改 1 字节 → **写 1 字节**，249 ms（几乎全是 `FlushFileBuffers`） |
  | `rewrite` | 其余情况（长度变了 / 有平移） | 逐段写临时文件 → 落盘 → 原子替换 | **1.78 s**，257 段 |
  | `rewrite-cross-volume` | 临时文件与目标不同卷（P6 另存为才会产生） | 同上，临时文件写在目标那侧 | — |

  - **`crates/core/src/save.rs`（新）**：三档策略、`SavePlan`（可断言的中间量）、
    进度回调 + `AtomicBool` 取消、磁盘空间预检（报「还差多少」）、`WRITE_CHUNK = 4 MiB`
    逐段写（**峰值额外内存 4.19 MB，与文件大小无关**）。
  - **`crates/core/src/save/sys.rs`（新）**：三个系统动作 —— `GetDiskFreeSpaceExW`
    可用空间、`FlushFileBuffers` 落盘、`ReplaceFileW` / `MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)`
    原子替换。这是 core 里唯一的 `unsafe`，收在一个文件里（打开路径一次都不会走到）。
  - **`crates/shell/src/save_worker.rs`（新）**：**后台线程保存**，主线程每轮消息间隙
    轮询进度。文档的字节走快照（`SegmentReader` + `AddBuffer` 拷贝）——
    保存期间用户**仍可继续编辑**，那种情形下不收口文档（否则新敲的字会静默消失）。
  - **保存之后**：`AddBuffer::clear_after_save`、片段树重置为「单片段指向新文件」
    （否则后续每次保存都退化成全量）、`mark_saved`（撤销栈**保留**）、旧侧车删除。
  - **界面**：`Ctrl+S` 保存、`Esc` 取消、状态栏 `保存中 42%` / `已保存（…）` /
    `保存失败：…`、标题栏 `*` 标脏。
  - **`benches/src/bin/save.rs`（新）**：回答「保存多久 / 峰值额外内存 / 等长档
    是否真的只写改动字节」，三条硬断言进 `ok`。

- **P4b：编辑接到屏幕上（SPEC FR-2.1 / FR-2.2 / NFR-1.5）**

  光标、鼠标、键盘、视口跟随、剪贴板、撤销现在是一条完整的路。改动能进内存与
  撤销栈，屏幕上立刻可见。

  - **`crates/shell/src/caret.rs`（新）**：纯逻辑的光标/选区层，不含任何 Win32 类型。
    像素 ↔ (行, 列) ↔ 字节偏移的换算**只有一条链**（`chars_with_offsets` 是全模块
    唯一的字符切分点）。CJK 占 2 屏列、Tab 进到下一个 4 列制表位、行尾后的点击、
    非法 UTF-8 都走同一条路。`ROW_READ = 64 KiB` 由 `DocSource::read` **唯一一处**
    硬钳 —— 那是「光标永不读整个文件」的可执行形式。
  - **`crates/shell/src/editor.rs`（新）**：编辑接线层。`EditOutcome` 明确区分
    「改了（带区间）/ 没改 / 被拒绝（只读）」，只读文档的按键因此能给出状态栏提示
    而不是静默无效。
  - **`crates/shell/src/clipboard.rs`（新）**：`Ctrl+C/X/V`。**只在按键路径上调用**，
    启动路径一行都不碰（`OpenClipboard` 会跨进程问所有者窗口，那会污染 T1）。
  - **按键**：方向键 / `Home` / `End` / `PageUp` / `PageDown` / `Delete` / `Backspace` /
    `Enter`（按 `conformance.eol` 插本文件的换行风格）/ `Ctrl+A` / `C` / `X` / `V` /
    `Z` / `Y` / `Ctrl+←→` 按词 / `Shift+方向键` 扩选。`WM_CHAR` 只收可打印字符 ——
    `Enter`/`Esc`/`Backspace` 一律走 `WM_KEYDOWN`（中文输入法下 `WM_CHAR` 语义不稳）。
  - **鼠标**：单击定位、双击选词、三击选行、拖动扩选（`SetCapture` 让指针移出窗口
    后仍能继续选）。
  - **视口跟随**：光标离开视口时按 `ScrollRequest::ToLine` 滚动，只重画必要的区域。
  - **渲染**：光标是 2 px 竖条 + 当前行高亮带；选区有独立底色（`SELECTION_BG`）。
  - **状态栏**：`行 N, 列 M`（1 基，列按**屏幕列**算），有选区时加 `· 选中 K 字`。
  - **`benches/src/bin/keystroke.rs`（新，NFR-1.5 的验收）**：每个「按键」完整跑
    「插入 → `end_edit` → 视口跟随 → 重排一屏」。硬断言 `key_us_max ≤ 16 ms` 与
    `bytes_read_per_key_p50 ≤ 128 KiB`，**8 MiB 与 1 GiB 都必须过**。

    实测（300 次按键，每 30 次回车一次）：

    | 文件 | p50 | p90 | max | 每键读量 |
    |---|---|---|---|---|
    | 8 MiB | 83 µs | 96 µs | 141 µs | 131,072 B |
    | 1 GiB | 87 µs | 101 µs | 131 µs | 131,072 B |

    两个尺寸同一量级、读量完全相同 —— 这是「按键成本与文件大小无关」的直接证据
    （P4a 之前 1 GiB 上单次按键实测 237 ms）。
  - **修掉一个数据层的真 bug**：`PieceTree::offset_of_line` 在**任何编辑之后**返回
    错误的行首。根因是旧实现按「每片有多少条行尾」在树上下降，隐含前提是「每片起点
    都是行首」—— 删除会把一片切成两半，后半截的起点在行的中间，前提立刻不成立。
    症状是「连按退格只有第一次生效」「上下移动光标落到行中间」。重写成按字节游标
    走 `chunks`，并为**跨片段边界的 CRLF**（`\r` 在片 A 尾、`\n` 在片 B 头）做了补偿。
    回归测试 `offset_of_line_matches_the_reference_after_edits` 拿字节参考模型对拍
    （旧测试只验往返一致，错位之后两个函数会一致地错，抓不到）。
- **P3：撤销/重做 + 编辑后的行号（SPEC FR-2.2 / §5.2）**
  - **新模块 `crates/core/src/undo.rs`**：`UndoStack` / `UndoEntry` / `RemovedSpan` /
    `CoalesceScope`。**一个撤销单元 = 一个已提交的事务** —— 不引入第二套分组逻辑，
    压栈点是 `Document::end_edit`。
  - **逆操作的表示**：`Insert` 的逆是 `Delete`；`Delete` 的逆是「把那几个字节原样插回」。
    实现上**在提交事务时把被删区间拷进 `AddBuffer`**（`EditOp::Insert` 只能引用修改缓冲，
    而被删的字节可能来自 mmap）。代价是「一次删除 = 一份同量级副本」，换来的是
    「撤销不需要知道来源」。零拷贝的一半留给了「整段都来自 `Add`」的情形。
    **被否决的方案**：只记 `(at, len)`（跨片段时说不清从哪取回）、推迟到撤销时再取
    （那时字节已经被删掉了）。三种方案与它们的具体失败方式写在模块文档里。
  - **逆操作的偏移就是 `at` 本身**（不需要换算）。这一条我错了四次：`at-suffix`、
    `at+suffix`、墓碑模型……真正的错在**快照取的位置**（要按「ops[0..i] 都已应用」的
    状态取），而不是偏移要换算。现在的实现在内存里正序重放一遍取快照、逆序走一遍验结果，
    并由 `debug_assert_eq!(cur, base)` 当场抓住任何偏差。
  - **撤销/重做都走同一条 `apply_ops` 事务路径**（一个单元 = 一次树操作），不逐条改树。
  - **分组是显式的**：`Document::coalesce_next(scope)` + `break_undo_batch()`。
    合并键 = `(编辑类别, 输入批次号)`，所以「按住键敲 5000 个字」（途中
    `MAX_OPS_PER_TXN` 自动提交过一次）是**一个**撤销单元 —— 这是把
    `auto_commits_from_a_held_key_stay_one_undo_unit` 钉住的规则。
  - **保存点**：`Document::mark_saved()` 记下撤销栈位置，`is_dirty()` 变成
    「当前位置 ≠ 保存点」。于是「敲一个字再撤销掉」会自动变回干净，
    而不需要一个只会置真的标志。
  - **只读文档的 undo/redo 明确报错**（`Unsupported`），不是静默 no-op。
  - **`UndoEntry::range()` 给出这次撤销涉及的区间**，P4 拿它把光标放回去。
  - **`PieceTree` 新增 `line_of_offset` / `offset_of_line`**（用 `sub_bytes` /
    `sub_lines` 下降）+ `PieceSource` trait（「数一片 / 取一片字节」的通道）+
    行数缓存回填 `mark_lines`。**未编辑文档上的结果与 `LineIndex` 逐偏移对拍**
    （`line_of_offset_matches_index_on_a_clean_document`）。
  - **`Document` 新增** `undo` / `redo` / `can_undo` / `can_redo` / `undo_depth` /
    `redo_depth` / `undo_memory_bytes` / `coalesce_next` / `break_undo_batch` /
    `mark_saved` / `line_of_offset` / `offset_of_line` / `total_lines` /
    `line_query_reads` / `tree_lines_known`。
  - **`PieceRef` 多了一个 `lines` 字段**（是否已数过）。R1 定的「三字段」因此变成四个：
    「编辑后的行号」只能靠片段树自己数，而**数一片就要读它的字节**，调用方必须先知道
    这一片要不要读。现有调用点都按字段名访问，**一行都没改**。
  - **`EditOp` 加了 `Copy`**（三个标量字段）—— 撤销栈要反复按值搬运它们。
  - **如实记录的代价**：每次提交事务要读一遍**整页内容**（`transaction_base_bytes`），
    因为逆操作要在内存里重放。小文件是几微秒；**大文件上的一次编辑是一次全量读**。
    这是 P3 已知的短板，见 [phase-2/RESULTS.md §4](research/phase-2/RESULTS.md)。
  - **`total_lines()` 的口径**：行尾数 +（末尾不是行尾时 1）。空文档 0 行 ——
    与 `LineIndex::total_lines()` 和 `for_each_line` 三方对拍。

- **P2：数据层编辑 —— `AddBuffer` + 编辑事务 + `Document::insert/delete/replace`**
  - **新模块 `crates/core/src/addbuf.rs`**：`AddBuffer` —— 追加式修改缓冲（SPEC §5.1）。
    只追加不覆写，所以**旧片段永远有效**（撤销时重新引用同一区间即可）。
    代价是空间：删掉的、改写过多次的字节都还躺着。保存后由
    `clear_after_save` 整体丢弃。
  - **新模块 `crates/core/src/edit.rs`**：`EditOp` / `EditTransaction` / `apply_ops`。
    **一个事务 = 一次树操作**：`apply_ops` 一次性摊平片段、在 `Vec` 上按顺序模拟
    所有操作、再一次规范化重建。总成本 `O(k + n·log k)` 而非 `O(n·k)`。
  - **`Document` 新增** `insert` / `delete` / `replace` / `end_edit` / `flush` /
    `rollback_edit` / `is_dirty` / `has_pending_edit` / `pending_ops` /
    `add_buffer_bytes` / `committed_len`。
  - **`len()` 与 `committed_len()` 分开**：前者含未提交改动（用户看到的长度），
    后者是树上实际有的。**这条搞错过一次**：`insert(doc.len(), c)` 若拿到已提交
    长度，连续按键会全部插到同一位置 —— 实测得到反向字符串，被
    `many_keystrokes_share_one_commit` 抓出来。
  - **`EditOp` 必须自洽**：偏移裁剪在 `Document::delete`/`insert` **构造操作之前**，
    `apply_ops` 用 `debug_assert` 拒绝越界操作。理由：P3 的撤销栈要靠 `op.len`
    知道该恢复多少字节，静默裁剪会让它去恢复从未被删的字节。
  - **`read_range_into` 支持两个来源**：`Original` 走 mmap 分块读，`Add` 走缓冲
    一次 `extend_from_slice`。
  - **`IndexBuild::build` 在 `doc.is_dirty()` 时返回 `Unsupported`**：全量索引只扫
    `Original` 片段，编辑后文档偏移 ≠ 文件偏移，行号会错。报错好过给出看似精确的
    错数字。编辑后的行号见 P3。
  - **`benches/edit` 重写**：`--mode txn`（生产路径，每 10 次按键提交一次）
    vs `--mode raw`（P1 旧路径），报绝对值与 `growth_ratio`。
  - `projectdocs-core` 导出 `AddBuffer` / `EditOp` / `EditTransaction` /
    `apply_ops` / `CommitReport` / `MAX_OPS_PER_TXN`。

- **P1：片段序列换成平衡树（SPEC §5.1 / §6.2）—— 为写入路径铺地基**
  - `crates/core/src/piece.rs` 重写：`Vec<Piece>` + 前缀和数组 → **按节点数平衡的
    二叉搜索树**，每节点缓存**左子树的** `sub_bytes`（偏移查询）与 `sub_lines`
    （行号查询，P3 起用）。
  - **对外契约一字未改**：`chunks` / `total_bytes` / `piece_count` 三个入口的签名与
    语义都不变，`document.rs` 与 `index.rs` **一行都没动**。这是 R1 就刻意留下的
    「无痛换树」约束，P1 收了它的利息。
  - 新增 `Piece::lines`（`LINE_COUNT_UNKNOWN` = 还没数过）+ `PieceTree::total_lines` /
    `lines_known`，为「行号 ↔ 偏移」的 O(log n) 双向查询准备缓存。
  - 新增 `PieceTree::at(index)`（按片段下标读）、`insert_at(pos, piece)`、
    `remove_range(start, end)`、`normalize()`、`check_invariants()`。
  - **合并规则只有一处实现**（`normalize_pieces`）。`push_piece` / `insert_at` /
    `remove_range` 全部经它，所以三条路径不可能给出不同答案 —— 这是第一版
    「就地改长度 + 局部删」把行尾数弄丢之后定下的纪律。
  - 新基准 **`benches/src/bin/edit.rs`**：把「编辑成本随片段数增长」变成可测数字。
    `.\run.ps1 -BenchOnly edit`。
  - `Piece` 与 `PieceTree` 的 `Debug` 手写：`PieceTree` 只报片段数/字节/行数，
    不打印整棵树（那是几万行）。

- **P0：测试临时目录收归仓库内 —— 修掉 141 个 `os error 5` 假红**
  - 新增 **`crates/testutil`**：`process_dir(sub)` / `TempPath` / `Rng`。临时文件一律
    落在 `.pdc-tmp/<crate>/<pid>-<seq>-<name>`，`Drop` 时自删。
  - 迁移 15 处调用点（core / text / shell + `gen` / `open` / `tier` / `tb2` 四个基准）。
    顺带修掉两处「用字面路径假装不存在的文件」的测试。
  - **它不是 `[dev-dependencies]`**：单测写在 `src/**/tests.rs` 里属于 **lib target**，
    而 dev-dependency 对 lib target 不可见。所以是普通依赖 + `[lints.cargo]
    unused_dependencies = "allow"`（`cargo build` 不带 `cfg(test)` 时确实看不到引用）。
  - `.gitignore` 加 `/.pdc-tmp/`。
- **R8：命令行接口补全 + 基准套件 + 阶段一成果汇编（SPEC §9.2 / §13 / §11）**
  - **`文件:行[:列]` 完整实现**：`editor a.txt:12:3` 真的跳到第 12 行。
    走的是 **`ScrollRequest::ToLine`** —— 与用户按 `Ctrl+G` 输入行号回车**完全同一条路径**，
    所以「命令行能定位」与「键盘能定位」不可能一个成立一个不成立。
    Windows 盘符 `C:\a.txt:12:3` 由 `target::split` 按「冒号右边是不是纯数字」判定，
    实测定位到第 12 行。列被解析并记录，但**只读阶段没有光标，所以列不参与定位**
    （`--help` 里写明了这一点，没有假装支持）。
  - **`--wait` 实现**：进程阻塞到窗口关闭才退出。**诚实说明**：行为与不带 `--wait`
    时相同（消息循环退出 = 窗口关闭），差别只在**契约** —— 不带时退出意味着「程序跑完了」，
    带时意味着「用户看完了」。不改任何等待逻辑，是因为默认行为本来就已经满足它；
    硬加一个 `WaitForSingleObject` 只会多一层无意义的等待。
  - **`--json` 实现**：所有诊断输出（打开报告、T1、各阶段耗时、索引状态）合成
    **一行 JSON 到 stdout**；stderr 只留真正的错误。字段名与 `benches/*` 对齐
    （`map_us` / `first_screen_layout_us` / `t1_us` …），消费方不需要维护两套名词表。
    没有 `null`：缺失的量是 0 或空字符串。`exit_code` 字段与进程退出码**永远一致**。
  - **`--startuptime` 的 JSON 形式**：`--json --startuptime` 时主 JSON 行里多一个
    `"marks":{名字 → elapsed µs}` 对象（含 `proc_start` 到 `quit_after_first_frame`），
    仍是一行。
  - **`--diff` 明确未实现**：R0–R7 的做法是「接受并忽略」，那会让脚本以为对比跑过了。
    R8 起它是一条明确的 `Action::Diff` 分支：**只解析、不打开窗口、退出码 3**。
    操作数不是恰好两个时是**参数错误（2）**而不是「未实现（3）」—— 后者会让用户以为命令用对了。
  - **退出码成表并写进 `--help`**：0 正常 / 1 打开失败 / 2 参数错误 / 3 未实现 /
    **4 窗口创建失败**（新增：与「打开失败」区分开 —— 前者换台机器就能好，后者要改路径）。
    `cli.rs` 的 `EXIT_*` 常量、`--help` 表格、README 表格三处一致，并由单测钉住。
  - **`--help` 重写**：旧版把 `--wait` / `--json` 写在「已接受但本阶段未实现」下面
    （它们现在**是实现了的**），而 `--diff` 却被写成一行普通选项。新版每条都标了退出码，
    并把「未实现」单列一节、把「本阶段还没有的功能」逐项点名。
  - **新基准 `tb2`**（SPEC §13 的第五个，之前一直缺）：用 **NTFS 稀疏文件**造逻辑
    **1 TiB**、占盘约 128 KiB 的文件，测四件事：① u64 偏移不被 32 位截断（**硬断言**）；
    ② `Document::open().len()` 精确等于逻辑大小；③ 跳转到末尾；④ 16,384 步全范围游走
    + 跨 1 GiB 窗口滑动。另加一组**近距游走对照**（同窗口内 4 KiB 步长），
    用来把「页错误」与「重新映射 1 GiB 窗口」两种成本分开。
  - **`probe` 补上跨进程口径**：以前只报 `probe_ms`（`main` 内部，0.006 ms），
    读起来像「地板极低」，但 SPEC §13 的「< 20 ms」指的是**进程创建 → 退出**。
    现在自己启动自己 N 次，同时报 `wall_us_p50`（13.0 ms）与 `inner_us_p50`。
  - **`run.ps1 -Bench` 重写**：跑全部八个基准，每个先打一行「回答什么问题」，
    JSON 落盘到 `benchdata/results/<stamp>.json`。`-BenchOnly open,scroll` 只跑指定的。
    旧版只跑 `gen` + `open` 两个，其余七个从来没进过一键脚本。
    （**P9 注**：R8 当时是八个；阶段二新增 `keystroke` / `save` / `search` / `highlight`
    之后是 **13 个**，见本文件顶部的 P9 条目。）
  - **`research/phase-1/RESULTS.md`**（新）：R1–R8 的实测表（14 行核心指标，每行注明
    SPEC 编号、实测值、状态、数据来源命令）+ 与 SPEC 的**六条偏差逐条归因** +
    未验证项清单 + 阶段一交付对照表。**全部从一次完整复跑的结果里取**。
  - **新模块 `crates/shell/src/report.rs`**：人读与 JSON 两条序列化路径放在一处，
    保证它们报的是**同一组字段值**（分两处写迟早出现「人读说 232 µs、JSON 说 0」）。
    JSON 字符串转义手写（六条规则），不为 5 个字段引序列化依赖。

### 修复

- **P6：`app::tests` 的两条测试争用全局 `CELL`**（既有问题的暴露，不是 P6 引入的）。
  `set_content_installs_rows_and_status` 与 `open_failure_shows_a_message_instead_of_rows`
  并行跑时会互相覆盖 `static Mutex<WindowCell>` 里的视口，后者偶发读到前者留下的
  `viewport.rows` 而报红（单跑必绿、整套跑 2 次红 1 次）。修法：加一把测试专用的
  `CELL_TEST_LOCK`，三个动 `CELL` 的测试串行；生产侧 `set_content` 补注
  「`set_viewport` 换掉整个 `Viewport`（含 `rows`）」。修后连跑 6 次全绿。

### 变更

- **P6：`WM_CLOSE` 不再直接退出** —— 它投一个 `ScrollOp::RequestClose` 给主线程，
  由 `close::decide` 决定「直接退 / 弹面板 / 挂在保存上」。返回值改成 `LRESULT(0)`：
  交给 `DefWindowProcW` 它会**立刻** `DestroyWindow`，而那正是有未保存改动时不想做的。
- **P6：`Ctrl+Shift+S` 从「刻意不接」变成「另存为」** —— P5 当时不接是对的（接一个
  什么都不做的键比不接更糟），现在它是真的。
- **P6：`--help` 新增「其他」一节**（`--quit-without-save` 与它的风险），
  并把「键位（只读浏览）」更新成「键位（编辑）」+「关窗」两节。
  「还没有的功能」那一节也去掉了已经做完的编辑/保存/撤销。
- **R8：启动指标口径拆分（SPEC §3.1 / §7.1）** —— 「冷启动 → 首帧」被拆成
  **T1（`main` → 首帧提交，进程内）≤ 60 ms** 与 **T2（进程创建 → 首帧提交）≤ 80 ms**，
  **T3（可输入）留待阶段二**。原来只有一句「≤ 80 ms」，而验收一直用 T1 — 两把尺子混用。
  实测：T1 **38.4 ms**、进程创建 **13.0 ms**、T2 **≈ 51 ms**。依据：RESULTS §3.1。
- **R8：扫描吞吐目标补「数据在内存」限定（SPEC §7.3 / §13）** ——
  「8 线程 > 30 GB/s」是**热缓存**下的目标；本机冷读盘实测 5.42 GB/s（加速 2.81×），
  瓶颈是磁盘+页错误而非算法。**目标不下调**，只补条件说明。依据：RESULTS §3.3。
- **R8：SPEC 附录 A 三行加注**（映射耗时、8 线程索引、1 TB 游走）——重测值或口径
  说明，每行回指 RESULTS。**不删除原数字**（无法确认当初测的是什么），只标「口径未复核」。
- **R8：`--help` 不再把已实现的功能列在「未实现」下**；`--version --json` 输出一行 JSON。
- **R8：`cli.rs` 的常量与退出码表集中到一处**；`main.rs` 的 `EXIT_NO_WINDOW` 从 3 改成 4
  （3 让给「未实现」，这与常见 CLI 约定一致）。
- **R8：`probe` 的 JSON 加上 `"probe":"probe"` 字段**（以前那行只有 `{"probe_ms": …}`，
  混在其它基准的 JSON 里无法按 `probe` 键分派）。

### 实测（P2 编辑事务，本机）

**事务把晚期单键成本压低 6.4 倍**（1 GiB 文件，2000 次编辑，片段 1→3000）：

| 模式 | 被测路径 | 早期 p50 | 晚期 p50 | 绝对成本 |
|---|---|---|---|---|
| `--mode raw` | 每次编辑直接改树（P1 旧路径）| 9 µs | **186 µs** | 基准线 |
| `--mode txn` | 每 10 次按键提交一次（**P2 生产路径**）| 1 µs | **29 µs** | **低 6.4×** |

**但 O(片段数) 没有消失**（扩展性实测，`--mode txn`）：

| 编辑次数 | 片段数 | 晚期 p50 |
|---|---|---|
| 1000 | 1500 | 22 µs |
| 2000 | 3000 | 27 µs |
| 4000 | 6000 | 68 µs |
| 8000 | 12000 | **148 µs** |

事务做的是「把常数除以 N」，**不是改变复杂度**。12000 片段时仍有 100× 余量，
但曲线是线性的 —— 片段数到 100 万时会撞 16 ms。

> **`growth_ratio` 的陷阱（P2 实测教训）**：事务模式的比值 29× 比 raw 的 21× **还大**，
> 因为早期值被压缩到 1 µs（接近计时分辨率）。所以判据用**绝对成本**
> （`last_us_p50` ≤ 1 ms），不用比值 —— 这一点写进了基准的注释。

**读路径零回归**（P2 复跑）：1 GiB 首屏 209 µs、滚动帧 122 µs、每帧读量 131,072 B、
索引内存 400 字节 —— 全部与 P1 同档。

### 实测（P1 换树之后，本机复跑：**没有回归**）

| 指标 | R8 基线 | P1 之后 | 判定 |
|---|---|---|---|
| 打开 1 GiB → 首屏 | 176 µs | **174 µs** | ✅ 同一噪声带 |
| 打开 8 MiB → 首屏 | 175 µs | **158 µs** | ✅ |
| 「与文件大小无关」 | 差 1 µs | **差 16 µs**（128× 大小差） | ✅ 仍成立 |
| 打开 1 GiB → 全索引 | 213 ms | **167–195 ms** | ✅（页缓存差异） |
| 1 GiB 索引内存 | 400 字节 | **400 字节** | ✅ 完全相同 |
| 滚动帧 p50 | 123 µs | **101 µs** | ✅ |
| 每帧读取量 | 131,072 B | **131,072 B** | ✅ 完全相同 |
| **编辑（P1 raw 路径）** | （无此指标） | **9 µs → 186 µs（20.7 倍，片段 1→3000）** | ⚠️ 见「编辑成本的现状」 |
| **编辑（P2 txn 路径）** | （无此指标） | **1 µs → 29 µs** | ✅ 但仍是 O(k)，见下 |

**这一张表的用法**：前七行证明「换树没碰坏读路径」（这是 P1 的唯一风险面）；
后两行是 P1 引入、P2 改善、但**仍未根治**的复杂度问题。

### 实测（R8，本机，2026-11-24 一次完整复跑）

| 指标 | 目标 | 实测 | 状态 |
|---|---|---|---|
| 打开 1 GiB → 首屏 | < 5 ms | **176 µs** | ✅ |
| 打开 1 GiB → 全索引（冷侧车） | ≤ 400 ms | **213 ms** | ✅ |
| 1 GiB 索引内存 | < 50 MB | **400 字节** | ✅ |
| 冷启动 → 首帧（T1，进程内） | ≤ 60 ms | **38.4 ms** | ✅ |
| 滚动帧 p50 | ≤ 8 ms | **123 µs**（1 GiB）/ **113 µs**（8 MiB） | ✅ |
| 每帧读取量 | 与大小无关 | **131,072 B**（两个文件同值） | ✅ |
| 进程启动地板（跨进程） | < 20 ms | **13.0 ms** | ✅ |
| 单行 100 MB | 不卡死 | 首屏 **1.432 ms**、跳转 **145 µs** | ✅ |
| 1 TiB 跳到最后 64 KiB（复用文件） | < 1 ms | **103 µs**（新建文件 19.9 ms） | ✅ / ⚠️ |
| 1 TiB 跨 1 GiB 窗口滑动 | — | **77 µs** | ✅ |
| 1 TiB 全范围游走 16,384 步 | 附录 A 记 3.86 s | **24.9 s**（1518 µs/步） | ⚠️ 见下 |
| 滚动帧 max | ≤ 8 ms | **37.5 ms** | ⚠️ 见下 |
| 扫描吞吐 8 线程 | > 30 GB/s（热缓存） | **5.42 GB/s**（冷读盘） | ⚠️ 见下 |

> **三条 ⚠️ 的归因（完整推导见 [RESULTS §3](research/phase-1/RESULTS.md#3-与-spec-原目标的偏差逐条归因)）**
>
> 1. **滚动 `frame_us_max` 37.5 ms**：慢的那一帧是**跨入新 64 MiB L1 区间的第一帧**，
>    要一次性建好该区间的 1 MiB 细锚点。用户跨 64 MiB 要按约 15,000 次 PageDown，
>    所以「进新区间付一次、之后 123 µs/帧」是正确的取舍；反过来（每帧都扫 64 MiB）
>    是每帧 78 ms —— 那才是不可接受的。R5 修掉的五个算法级缺陷把它从 78 ms 降到 123 µs。
> 2. **扫描吞吐 5.42 GB/s vs 30 GB/s**：SPEC 那个数是「数据在内存」的测量。本机单线程
>    1.75 GB/s 就是固态盘顺序读的量级 —— 瓶颈是磁盘与页错误。**目标不因数字好看而下调**，
>    只补条件（SPEC §7.3 已加注）。
> 3. **1 TiB 游走 24.9 s vs 附录 A 的 3.86 s**：`tb2` 同时跑了**近距对照**（同窗口内
>    4 KiB 步长）：**22 µs/步**。全范围游走每步跨一个 1 GiB 窗口，差额 **1,496 µs/步**
>    是 `munmap` + `mmap` 1 GiB 的成本。附录 A 那个数的口径在本仓库已无从复核，
>    故**标为「口径未复核」而不是改数字**。真实用户的普通滚动由 `scroll` 证明是 123 µs/帧。

### 修正（R8）

- **`extra_files` 把开关当成多余文件**：第一版按「不等于 path」筛选，于是
  `editor --json --quit-after-first-frame a.txt` 会打一行「其余已忽略：
  --quit-after-first-frame --json」。改成「不以 `-` 开头的才算位置参数」。
- **`probe` 的 `wall_*` 与 `inner_*` 混在一个数字里**：旧输出 `probe_ms` 只是 main 内部，
  被误读为「进程启动地板」。现在两个都报，并注明 SPEC 的 20 ms 指哪一个。
- **`tb2` 第一次 `set_len(1 TiB)` 报 `os error 112 磁盘空间不足`**：NTFS **不会**自动把
  `SetEndOfFile` 的结果标成稀疏，它按「已分配大小」检查配额。必须先调
  **`FSCTL_SET_SPARSE`**（`fsutil sparse setflag` 的同一个 IOCTL）。修好后
  `set_len` 只需 **47 µs**、占盘约 128 KiB。这是需求里「如果本机稀疏文件实际占盘很大，
  如实报告」那条的具体落点 —— 本机的真相不是「占盘大」，而是「不打标志就根本建不出来」。
- **`tb2` 把 NTFS 零填充吞吐误当成偏移运算成本**：第一版每步读 64 KiB，1 TiB 上
  16,384 个互不相邻的零区间各要展开一次 → **27 秒**，测的全是文件系统。改成每步读 1
  字节（只强制「这一页可访问」），并加近距对照组把两种成本分开。
- **`run.ps1 -Bench` 裸调用在 PowerShell 下不可行**：`[string[]]` 参数不带值时
  报「参数 'Bench' 缺少自变量」。改成 `[switch]$Bench` + 可选 `-BenchOnly <名字列表>`。

### 编辑成本的现状（P1 引入，P2 改善，**仍未根治**）

| 项 | 实测 | 影响 |
|---|---|---|
| **每次编辑仍是 O(片段数)** | `--mode txn`：片段 1500 → 22 µs、3000 → 27 µs、6000 → 68 µs、**12000 → 148 µs** | 曲线是线性的，片段数到 100 万时会撞 16 ms（NFR-1.5）|
| P1 旧路径（`--mode raw`） | 3000 片段时 **186 µs** | 已被 P2 的事务取代 |
| **P2 事务路径** | 3000 片段时 **29 µs** | **低 6.4 倍**；12000 片段时仍只有 148 µs（100× 余量）|
| 单次按键最慢值 | **69 µs**（txn）/ 400 µs（raw） | 均在预算内 |

**事务做了什么**：把「N 次编辑各付一次 O(k)」变成「N 次编辑共付一次 O(k)」。
**没做什么**：没有改变 `O(k)` 本身。

**为什么仍不做增量旋转**：P1 试过「就地拆分 + 局部删 + BST delete + 沿路径旋转」，
在**行尾数缓存**与**删除下标**上各错了一次，两次都是单测抓出来的。当前
「摊平 → 模拟 → 重建」只有一个循环，正确性显然。**先有正确，再有快**。

**什么时候必须修**：当一个真实场景能造出「片段数 > 10 万」的文档时。届时先看
`benches/edit` 的数字，再决定是加增量路径，还是「片段数达阈值时强制 normalize
并合并相邻片段」（后者更简单，且能真正减少 k）。

**判据用绝对成本，不用比值**：`growth_ratio` 在事务模式下是 29×（比 raw 的 21× 还大），
因为早期值被压缩到 1 µs。基准的硬断言是 `last_us_p50 ≤ 1 ms`，不是比值。

### 未完成（R8 之后仍然缺的，不在「新增」里假装有）

| 项 | 状态 | 归属 |
|---|---|---|
| **`--diff` 差异对比** | 只解析 + 明确报错（退出码 3） | 阶段三 |
| **数据层编辑**（`Document::insert/delete/replace`）| ✅ **P2 已完成**（含事务） | — |
| **界面上的编辑**（光标 / 按键路径 / 输入）| 完全没有：数据层能改，但没接到窗口 | 阶段二 P4–P5 |
| **撤销 / 重做** | 完全没有（事务已按「撤销单元」切好，等栈） | 阶段二 P3 |
| **保存 / 另存为** | 完全没有（`AddBuffer::clear_after_save` 已就位） | 阶段二 P7–P8 |
| **编辑后的行号**（索引在 dirty 时拒绝构建）| 编辑后界面只能显示 `≈` | 阶段二 P3 / P4 |
| **片段树编辑的 O(k) → O(log n)** | `benches/edit`：txn 12000 片段时 148 µs；仍是线性 | 见「编辑成本的现状」 |
| **语法高亮** | `Tier` 四档 + `is_long` 标记已就位，着色引擎未写 | 阶段二 P10 |
| **搜索 / 替换**（三层搜索） | 完全没有 | 阶段二 P9 |
| **实时重载**（FR-1.8，外部修改提示） | 完全没有 | 独立需求 |
| **落盘模式真正的落盘**（FR-1.7） | **只做检测**：> 2 GiB 置标志、状态栏显示 `[落盘模式]`，不写临时文件 | 阶段二 |
| **T3（`main` → 可输入）** | **已实测，但超预算约 9 倍**：p50 1055 ms / min 1016 ms（eager），预算 120 ms。1003 ms 来自首帧后的 `finalize_t1` 重绘。**阈值不放宽**，优化留待后续 | 见 NFR-1.2 |
| **按键 → 屏幕更新 ≤ 16 ms**（NFR-1.5） | **数据层已达标**（txn 最慢 69 µs）；端到端待 P5 验证 | 阶段二 P5 |
| **滚动跨 64 MiB 区间的首帧（36 ms）** | 可在索引完成后后台预建 L2 消除 | 阶段二优化 |
| **`bw` 的热缓存模式**（证明 30 GB/s 上限） | 需一个「反复扫同一内存缓冲」的模式 | 小改动，未做 |
| **1 TB 真实文件的顺序读 / 侧车行为** | 物理上造不出 1 TB 文件（稀疏只测偏移） | 有真 TB 文件的机器 |
| **多文件 / 分屏** | `editor a b` 只打开 a，其余打一行提示 | 未排期 |
| **`--wait` 返回修改状态 / 选中文本** | 只等，不跟踪修改（`is_dirty()` 已就位）| 阶段二 P11 |

### 新增（R7 及之前，保留）

- **R7：超长行保护与四档降级（SPEC §8.2 / §8.3 / FR-4.5 / NFR-3.4）**
  - **四档决策**（新模块 `crates/text/src/tier.rs`，纯 Rust、无 UI 依赖）：
    `Tier::decide(file_len, total_lines, long_lines)`。判定顺序**逐条对照 SPEC §8.2**：
    ① `≥ 200 MB` 或 `≥ 200 万行` → **结构**（SPEC 的「或」压过一切）；
    ② 可见区有超长行 → **纯文本**；③ `< 20 MB` **且** `< 30 万行` → **完整**；
    ④ 其余（20–200 MB）→ **视口**。三处表格重叠的格子因此各有一条单测钉住
    （`few_lines_but_huge_file_is_structural` / `many_lines_but_tiny_file_is_structural`）。
  - **打开时一次性决定、永不提升**：`Tier` 无 `set_*`/`promote`，唯一构造函数是 `decide`，
    唯一的手动入口是 `--tier <full|viewport|structural|plain>`（`Tier::from_manual`）。
    `Ord` 手工实现成「`Greater` = 更强的档」，否则阶段二的「不得提升」断言会永远为真
    —— 那等于永远没在检查（`tier_order_goes_from_full_to_plain`）。
  - **超长行检测**（新模块 `crates/text/src/longline.rs`）：`LONG_LINE_CHARS = 20_000`
    （字符，不是字节/列 —— CJK 一万字是 3 万字节、2 万列，按字节或列都会误判）。
    检测**只扫可见区 + 首屏**：判定点就在排版里（`layout_line` 本来就要逐字符走一遍）。
  - **SPEC §8.3 的三条行为**：①整行不着色 → `RenderedLine::is_long`（阶段二消费）；
    ②不换行 → 本项目本就不做软换行；③渲染截断 → `RenderedLine::truncated_at: Option<u32>`
    记下截断列。**行状态正确推进**：超长行仍是 1 个 `RenderedRow`、行号照样 +1。
  - **状态栏显示档位**（NFR-3.4）：末段 `T1 <x> ms` → `[完整]`/`[视口]`/`[结构]`/`[纯文本]`。
    依据三条写在 `view::render_status_full`：T1 是开发期口径（正规出口是 `--startuptime`）、
    档位是 FR-4.5/NFR-3.4 点名要用户可见的、且 `[结构]` 比 `T1 48 ms` 还短 4 个码元。
  - **基准** `benches/src/bin/tier.rs`：`tier --path <f>` 输出一行 JSON；
    `--longline` 额外测「跳进长行 / PageDown」的一帧，并**硬断言**三次操作各 < 50 ms。

### 实测（R7，本机）

| 场景 | 结果 | 判据 |
|---|---|---|
| `s1g.bin`（1 GiB） | **结构**档，判定 **0 µs**，首屏 878 µs | SPEC：≥ 200 MB → 结构 ✓ |
| `s8m.bin`（8 MiB） | **完整**档，判定 **0 µs**，首屏 801 µs | SPEC：< 20 MB 且 < 30 万行 → 完整 ✓ |
| 单行 **200 万字符**（打开+首屏） | **1,459 µs** | < 50 ms ✓ |
| 同上：跳进长行 / PageDown | **125 µs / 124 µs**（各读 131,072 B） | < 50 ms 且 ≤ 128 KiB ✓ |
| 单行 **100 MB**（打开+首屏） | **1,566 µs** | SPEC §11 阶段一「不卡死」✓ |

> **如实归因（两个真 bug 是在做超长行验收时被逼出来的）**
>
> 1. **`next_char` 是 O(n²)**（`crates/text/src/width.rs`）。旧实现对 `bytes[pos..]`
>    **整段**调 `std::str::from_utf8` 取最长合法前缀，于是每解一个字符就重扫剩余全部
>    字节 —— 64 KiB 的单行窗口实测 **70,915 µs**（`decode_lossy`）。也就是说
>    **R7 之前「单行 100 MB」真的会卡 51 ms**，只是 R1–R6 没有任何测试碰到这种形状。
>    改成「按首字节 + 第二字节的约束表定长，只校验那 ≤ 4 字节」后降到 **602 µs**（118×），
>    且 300 组随机字节与 `String::from_utf8_lossy` 逐串对拍仍然完全一致
>    （`lossy_decoding_matches_std_for_random_bytes`，包括 `error_len` 的 1/2/3 三种分支）。
> 2. **状态栏容量估算偏小 4 倍**（`status_capacity_units`）。R6 的 `usable/(字号×1.3)`
>    对 998 px/200% 算出 **26** 码元，而真实字体量出 71 码元 = 998 px（14.06 px/码元）。
>    加了第八段 `[结构]` 之后它被提前截成 `[…` —— 第一次截图里 NFR-3.4 直接失守。
>    重新标定成 `font_px × 0.49`（由实测量反解，`measure_gdi_reference_widths` 钉住
>    998/891 两个锚点）。同时 `describe_segment` 在语言为「纯文本」时省掉那一段：
>    它既与末段档位同名易混，又是实测 998 px 里压垮骆驼的 4 个字符（去掉后 891 px）。

### 新增
- **R5：滚动、跳转到行、跳转到末尾 —— 能真正浏览 1 GiB 文件（SPEC §2.1 FR-1.1 / §7.2 / §3.1 NFR-1.6）**
  - **滚动**：`WM_MOUSEWHEEL`（每格 3 行）、`WM_VSCROLL`（滚动条）、`VK_UP/DOWN/PAGEUP/PAGEDOWN/HOME/END`、
    `Ctrl+Home/End`。窗口过程只把请求投进邮箱（`ScrollOp`），真正的读取与重排由主线程在
    消息间隙执行 —— 与 R4 的索引轮询同一条纪律：**窗口过程不做重活**。顺带的好处是
    连续滚动天然合并（连按 5 次 PageDown 只重排 + 重绘一次）。
  - **`top_line: u64`**（SPEC §5.3：行号全系统 `u64`，1 TB 文件有 89 亿行）。
  - **脏矩形**（新模块 `crates/shell/src/dirty.rs`）：`DirtyRegion{body, status_bar, whole_window}`，
    `InvalidateRect` 只传精确矩形。一次滚动**只重画正文区 + 行号槽**；状态栏只在「行 M」
    文字真的变了时才脏。`DirtyRegion::default()` 是**全干净**（任何「默认全脏」都会退化成整窗全刷）。
    GDI 没有纹理平移（GDI-ASSESSMENT §3.3），所以正文区整片重画是必须的 —— 但**只能**重画正文区。
  - **跳转到行 `Ctrl+G`**：自绘单行输入条（复用 `ExtTextOutW`/`DrawTextW`），只收数字，
    Enter 确认、Esc 取消。**无索引时也不崩**：`LineIndex::locate_line` 的三条路
    （精确 / 索引外推 / 线性外推），状态栏显示 `≈`。`TextView::locate_view` 负责把估算落点
    **对齐到真正的行首**（向后找第一条行尾，代价 ≤ 128 KiB，与行有多长无关）。
  - **跳转到末尾 `Ctrl+End`**：`core::last_lines` —— 从文件尾读 ≤ 64 KiB，
    `memchr::memrchr` **反向**切行，取最后 N 行，最多回退 16 个窗口（有界）。
  - **性能测量**：`benches/src/bin/scroll.rs`（`--runs` / `--jump-end` / `--no-index`），
    **必须报 `bytes_read_per_frame_p50`** ——「滚动不读全文」的唯一直接证据。
    基准内部带硬 `assert`：任何一帧超过 128 KiB 直接失败。
  - `PDC_DEBUG_SCROLL=1` 时每帧打 `scroll_frame <us> bytes=<n>` 到 stderr
    （热路径上只有一次 `OnceLock` 读，不开这个开关时零成本）。
  - 隐藏选项 `--goto-line <N>` / `--goto-end`：与 `Ctrl+G` / `Ctrl+End` **走同一条路径**，
    供截图验收用（截图里看到的行号就是真实操作的结果）。
  - 状态栏格式：`<名> — <字节> 字节 · 共 <n> 行 · 行 <m> · T1 <x> ms`。
    「共 N 行」（索引给）与「行 M」（视口给）是**两个独立的段** —— R4 的单段格式在滚动
    之后会显示成「共 5000000 行」（当前行号把总行数顶掉了），这个 bug 在 R5 的截图
    验收里被抓到并修掉。

### 实测（R5，本机）

`scroll --runs 100`（每帧滚 3 行，与真实滚轮一致）：

| 指标 | 1 GiB | 8 MiB | 目标 |
|---|---:|---:|---|
| `frame_us_p50` | **150 µs** | **126 µs** | ≤ 8 ms ✓ |
| `frame_us_p90` | 214 µs | 153 µs | — |
| `frame_us_max` | 41,558 µs | 4,472 µs | 见下 |
| **`bytes_read_per_frame_p50`** | **131,072 B** | **131,072 B** | ≤ 128 KiB 且与大小无关 ✓ |

`scroll --jump-end`（1 GiB）：**`jump_end_us` 61 µs**（p90 78 µs），读 **65,536 B**，28 行。

**「与文件大小无关」的证据**：`bytes_read_per_frame_p50` 在 1 GiB 与 8 MiB 上是**同一个数**
（131,072 B = 128 KiB）。帧耗时会被页缓存与调度影响，但这个数字不会 —— 谁把读取写成
`read_range(0, len)`，它会立刻变成文件大小。

**`frame_us_max` 的 41 ms 如实归因**：它不是稳态，是**跨入新的 64 MiB L1 区间的那一帧**
（一次性建好该区间的 1 MiB 细锚点，约 36 ms）。用户跨过 64 MiB 要按 15,000 次 PageDown，
所以「进新区间付一次、之后每帧 150 µs」是对的取舍；反过来（每帧都扫 64 MiB）才是
不可接受的那个。

### 修掉的缺陷（都是 R5 的性能断点，逐条记为证据）

1. **`offset_of_line` 从不使用 L2 细锚点**（78 ms/帧）。L2 建了，但查询按
   **字节偏移**找「最近的细锚点」，而 L1 锚点的 `byte_offset` 恰好**就是**区域起点 ——
   永远返回空，一条都用不上。改成按**行号**找（`last_anchor_at_or_before_line`）。
2. **`offset_of_line` 找到目标行也不停**（3.6 ms/帧）。`for_each_eol` 收 `FnMut`，
   调用方无法止损，于是每次都白扫完整个 64 MiB。新增 `scan_eols_until`
   （回调返回 `false` 就停），实际扫描量回到「细锚点到目标行」。
3. **`ensure_l2` 是 O(候选数 × 区间长度)**（2.66 秒！）。它对每个候选调
   `count_eols_in(base_off, p)`，64 个候选 × 平均 32 MiB = 2 GiB 的重复扫描。
   改成**一趟数出来**（游标只进不出），降到 **45 ms**。
4. **`EolCounter::push` 是逐字节循环**（25 ms/MiB，约 40 MB/s）。换成
   `memchr::memchr2_iter`（与 `text::for_each_line` 同一个 SIMD 原语）。
5. **`SegmentedMap::verify_unchanged` 每次读块都 `stat`**（5 次/查询 ≈ 5 ms）。
   加 2 ms 的 `stat` 缓存窗口（`AtomicU64` 存相对毫秒）。安全性说明：真正的越界保护
   来自操作系统的映射页错误，这个 stat 只是「尽早给出友好错误」的优化；换窗口
   （`make_window`）**不**走缓存。

修完之后：**78 ms/帧 → 150 µs/帧（约 520 倍）**。这五条没有一条是「调参」——
全是算法量级上的错，所以两条新的守门测试（`l2_accelerates_without_changing_the_answer`、
`l2_makes_repeated_lookups_much_cheaper_than_the_first_one`）专门钉住
「L2 必须被用上」与「加速不能改变答案」。

### 其它（R5）

- `crates/core` 新增依赖 `memchr`（原来只有 `text` 用）—— 反向切行要 `memrchr`，
  同一族 SIMD 原语、同一个版本，不引入新的依赖树。
- 滚动读取收在 `TextView::load_window` / `locate_view` 两个入口，
  上限常量 `SCROLL_READ_BYTES = 128 KiB` **只有一处**。
- 截图：`research/gui-mode/data/shots/r5-mid-5m.png`（跳到第 5,000,000 行）、
  `r5-end.png`（跳到末尾）。复现：`pwsh -File research/gui-mode/shot-goto.ps1 -Line 5000000 -Out ...`。

- **R4：稀疏两级行索引 —— 后台并行构建、可取消、侧车持久化（SPEC §5.2 / §6.1 步骤 7 / §7.3）**
  - `projectdocs-core::index`：`LineIndex` —— **L1**（每 64 MiB 一个 `Anchor{byte_offset, line_no}`，
    `Vec<Anchor>` 顺序存储）+ **L2**（按需每 1 MiB，`HashMap<区域起点, Vec<Anchor>>`）。
    **行号是全局绝对行号**，不是区域相对行号 —— 这条语义在 `Anchor` 文档、`merge_prefix_sums`
    注释、`l2_anchors_carry_absolute_line_numbers` 单测里各钉一遍
  - 查询：`line_of_offset`（二分 L1 → 有 L2 扫 ≤ 1 MiB、否则 ≤ 64 MiB，返回
    `LineLookup{line, exact}`，未完成时 `exact=false` 即 SPEC 的 `≈ N 行`）、
    `offset_of_line`（二分 L1 **按 line_no** → 区间内扫）、`total_lines`（仅 complete 时精确）、
    `has_l2` / `ensure_l2`（按需建立，显式调用）
  - **并行构建**：每个任务扫一个 L1 区间，只产出 `ChunkResult{first_anchor_byte, line_count_in_chunk}`；
    收敛后按区间顺序做**前缀和**得到绝对行号（「分块独立 → 全局合并」）。
    区间间唯一耦合是跨边界的 `\r\n`，由 `EolCounter` 的块尾裸 `\r` 状态处理；
    `parallel_and_sequential_agree` / `chunked_scan_matches_single_pass` 把切点压在 `\r\n` 中间对拍
  - **取消**：`Arc<AtomicBool>`，每个内层 **4 MiB** 步检查一次；取消后保留已完成部分，
    `complete = false`，查询降级为估算
  - **进度**：`AtomicU64` 已完成字节，`progress() -> (done, total)` + `percent()`
  - `LineIndex::memory_bytes()` 用 `size_of` **精确算**（不估算）
  - `SegmentedMap::share()` / `SegmentReader`：并行时每线程一个独立映射器，
    共享文件句柄与**文件代际**（避免「同一份文档的两个版本」），各自滑动窗口
  - `Document::{map, map_mut, map_share, source_read_at, original_runs}`：给索引的流式读取入口
  - `projectdocs-core::indexfile`：`.pdindex` 侧车（**不是** SPEC 原文的 `.dshindex`，项目已改名）。
    56 字节头 = 魔数 `PDCIDX01` + `version` + `file_len` + `mtime`(i128 纳秒) +
    `first_1mib_hash`(**手写 FNV-1a 64**，不引依赖) + `line_count` + `anchor_count` + 锚点数组。
    **三项全匹配**（len + mtime + 首 1 MiB 哈希）才信任；**哈希只读首 1 MiB**；
    写入用**临时文件 + 原子 rename**；截断/魔数错/版本错/长度不符/锚点不自洽 → **静默重建**
  - `projectdocs-shell::index_worker`：打开时**先读侧车**（命中则立即有行数、不启线程），
    未命中则 `std::thread`（**不引 async 运行时**）里跑 `IndexBuild::build_from_reader`
  - 索引完成后**回填状态栏**：`<名> — <字节> 字节 · 共 <n> 行 · T1 <x> ms`；
    未完成时 `· 共 ≈ 行数计算中 32%`。用 `WM_TIMER`（60 ms，**仅在索引未完成时**装）
    驱动轮询，完成即 `KillTimer`；重绘**只失效状态栏那一条矩形**（不整窗刷）
  - `editor --no-index`：不建索引（给基准与「只想看文字」的场景）
  - `projectdocs-platform::{Timer, MessageLoop::run_with_pump}`：可 Drop 的 `SetTimer` 封装
    + 每消息后的泵钩子
  - **新 trace 标记**：`index_sidecar_hit` / `index_background_start` /
    `index_background_done`（后两者都晚于 `first_frame_committed`，这是 NFR-2.4 的可执行证据）
  - `benches/bw`（新）：扫描吞吐与线程扩展性，`--threads 1,2,4,8,16`，每行一个 JSON，
    含 `gbps` 与 `speedup_vs_1t`
  - `benches/open`：新增 `index_us_p50`（冷，无侧车）、`index_us_warm_p50`（侧车命中）、
    `index_anchors`、`index_bytes`、`sidecar`，以及 `--no-index`
  - `crates/core` 新增依赖 `rayon = "1.12"`（`[workspace.dependencies]`，**只有它用**；纯 Rust，NFR-4.1）
  - 截图：`research/gui-mode/data/shots/r4-index-done.png`、`r4-statusbar-zoom.png`
  - `.gitignore`：新增 `*.pdindex`（保留 `*.dshindex`）+ `*.pdindex.tmp.*`

### 实测（本机）
- **吞吐/加速比**（1 GiB，`bw` 各 3 轮）：1 线程 1,200 ms / 0.90 GB/s（1.00×）；
  2 线程 637 ms / 1.69 GB/s（1.88×）；4 线程 362 ms / 2.97 GB/s（3.32×）；
  **8 线程 226 ms / 4.74 GB/s（5.30×）**；16 线程 170 ms / 6.32 GB/s（7.07×）
- **1 GiB 索引耗时与内存**：冷 175 ms（`open` 单次，1 线程池以外另行实测 8 线程 226 ms）；
  索引内存 **400 字节**（17 锚点 × 16 B + `LineIndex` 结构体），侧车 328 字节
- **侧车命中**：1.58–1.61 ms（< 5 ms 目标）
- **首帧不受影响**：trace 实测 `index_background_start` @14,998 µs、`first_frame_committed`
  @65,137 µs、索引完成 @181,929 µs —— 首帧比索引早 **116 ms**
- **归因（如实报告）**：8 线程 4.74 GB/s 低于 SPEC §7.3 的 34.5 GB/s（12.2 倍）数字。
  SPEC 那个数是「数据已在内存」的测量；本机冷读盘顺序读约 1 GB/s（单线程 1.2 s 印证），
  瓶颈是**磁盘 + 页错误**，不是算法。加速比 5.3×（8 线程）也低于 12.2×，同样是 I/O 饱和所致
- **R3：文本层首屏渲染 —— 行切分、CJK 宽度、GDI `ExtTextOutW`**
  - `projectdocs-text::lines`：`for_each_line(bytes, base, |offset, len_no_eol, eol_len|)` +
    `LineBlockScanner`（跨块携带状态，输出与一次性切分逐行相同）。LF/CRLF/CR 混排；
    热点循环换 `memchr::memchr2_iter`（SIMD），**纯 Rust 参考实现保留在 `#[cfg(test)]` 里做
    property 式对拍**（随机字节流 + 随机 `\r`/`\n`，500 例；随机分块 200 例；每一刀的切点全比一遍）
  - `projectdocs-text::width`：`char_width(c) -> u8`（表驱动、区间二分）。CJK 表意文字/假名/
    韩文音节/全角标点/全角字母 → 2；控制符与零宽格式符 → 0；其余 → 1。另含 `tab_advance`
    （4 列制表位）与 `Utf8Stream`/`next_char`（**流式** UTF-8 解码，非法字节 → U+FFFD，
    用 `from_utf8` 的 `error_len()` 定位，与 `String::from_utf8_lossy` 逐串对拍 300 例，不 panic）
  - `projectdocs-text::layout`：`layout_line` 把一行字节排成 `Vec<u16>` + 列数 + 是否截断；
    Tab 按 x 位置展开（不改字节）、CJK 占 2 列、超长行按视口列数截断（不格式化整行，SPEC §8.3）
  - `projectdocs-text::view`：`TextView` —— 从 `Document` 只 `read_range(0, 64 KiB)`、
    只排 `视口行数 + 2` 行。接口按 R4 的形状写成 `layout_from(base, base_line, bytes, rows, cols)`
  - `projectdocs-shell::view`：**真的渲染文件内容**。整片 `FillRect` + **逐行 `ExtTextOutW`**
    （不用 `DrawText`，见 GDI-ASSESSMENT §3.2）；Consolas 按名创建，中文回退交给 GDI 的
    font linking（复用 R2 的结论，未引入任何纯 Rust 字体栈）；行号槽右对齐、光标竖条、当前行带；
    深色主题 `#1E1E1E`/`#D4D4D4`/`#858585`/`#282828`，状态栏 `#007ACC` 底白字
  - 状态栏格式改为 `<文件名> — <字节数> 字节 · 行 <top+1> · T1 <x> ms`
  - 新 trace 标记 **`first_screen_layout`**（从 `first_screen_scan` 起算的 delta）：首屏切分 + 布局
  - `benches/startup` 输出 `first_screen_layout_us_p50/min` 与 `text_rows_p50`；
    `benches/open` 增加 `layout_us_p50/min/p90` 与 `read_bytes`（**不开窗口**，纯 CPU 证明与文件大小无关）
  - `sample/hello.md`（< 1 KB）：CJK 宽度、Tab 制表位、emoji、长行裁剪的一屏样例
  - `crates/text` 新增依赖 `memchr = "2.8"`（`[workspace.dependencies]`，**只有它用**）
  - 截图：`research/gui-mode/data/shots/r3-1gib-first-screen.png`、`r3-cjk-width.png`
- **R2：原生 Win32 窗口与 GDI 分层首帧，T1 ≤ 60 ms**
  - `projectdocs-platform::win32`：真的建窗并跑消息循环。新增 `enable_per_monitor_v2`（DPI）、`set_window_proc`（换上携带状态的分派器）、`show`、`repaint_now`（`UpdateWindow`，首帧同步路径）、`flush_to_compositor`（`DwmFlush`，首帧提交的可观测点）、`is_visible`（断言「建窗时不可见」）、`size_from_lparam`
  - `projectdocs-shell::app`：启动顺序按 SPEC 逐条落地并注释 —— `DPI 感知 → RegisterClassW → CreateWindowExW(不可见) → （映射首屏 + 建 Document）→ ShowWindow → 首帧 GDI → DwmFlush → 消息循环`
  - `projectdocs-shell::view`：**R3 唯一需要改的文件**。`draw_frame` 用 `FillRect` 铺底 + `ExtTextOutW` 画状态栏（`<文件名> — <字节数> 字节 · <档位> · T1 <x> ms`）与正文自检文字；中文字体按名请求 `Microsoft YaHei UI`（不枚举，SPEC §7.1）
  - `PDC_LAYER=eager|lazy`（默认 `eager`）：两种启动顺序的实测对比见下
  - `editor --quit-after-first-frame`（隐藏选项，供基准重复测 T1）；`--startuptime` 在窗口路径上改为**首帧提交后**写 stderr
  - `projectdocs-benches::startup`：跨进程 T1 测量，每轮一个新进程，输出 p50/min/p90 一行 JSON
  - `run.ps1 -Open <file>`（弹出窗口）与 `-Probe startup`（两种顺序各测 20 次）
- **R1：分段映射 + 片段树，打开时间与文件大小解耦**
  - `projectdocs-core::map`：`SegmentedMap` —— `memmap2` 滑动窗口映射（默认 1 GiB 窗口、64 KiB 对齐、预取相邻一个窗口），带 NFR-2.3 元信息校验（`(len, mtime)` 变化 → `CoreError::FileChanged`）
  - `projectdocs-core::piece`：`PieceTree` —— `Vec<Piece>` + 前缀和，`open_whole` 建单片段树 O(1)；`chunks(range)` 不复制字节；`push_piece`/`normalize` 预留 SPEC §6.2 的合并规则
  - `projectdocs-core::document`：`Document::open` 只做 stat → 映射首窗口 → 建单片段树（**不读全文、不建索引、不数行**）；`read_range` / `first_line_window`；`OpenOptions` 为 R6 的 `--readonly` 预留
  - `projectdocs-core` 新增 `--startuptime` 标记常量：`map_open`、`doc_ready`、`first_screen_scan`
  - `projectdocs-shell`：`editor <文件>` 真的打开文件，stderr 报「打开 <path>：<len> 字节，首屏 <n> 字节，耗时 <map_us> µs（映射）/ <total_us> µs（总计）」；打开失败退出码 1
  - `projectdocs-benches`：`gen`（生成指定大小/行密度的测试文件）、`open`（打开成本分解，输出一行 JSON，含 p50/min）
  - `run.ps1 -Bench`：一键 gen + open（8 MiB / 1 GiB）
- **项目骨架：workspace + 可运行的 `editor` 二进制**
  - `projectdocs-core`：`ByteOffset`/`LineNo` 统一 `u64`、`BufferId`、零依赖 `StartupTrace`、手写 `CoreError`
  - `projectdocs-text`：`newline_len`（LF/CRLF/CR 0/1/2）与 `TextStats` 字节统计，零第三方依赖
  - `projectdocs-platform`：原生 Win32 最小封装（窗口类/建窗/显示/消息循环 + DPI 探测），非 Windows 为存根
  - `projectdocs-shell`：`editor` 二进制，支持 `--version`/`-V`/`--help`/`-h`/`--startuptime`（报告写 stderr）
  - `projectdocs-benches`：`probe`（进程内启动地板，输出一行 JSON）
  - `run.ps1`（`-Build`/`-Run`/`-Test`）与 `.hidden/cargo-config.toml`（受限网络代理示例）
- 需求与设计说明书（SPEC.md），包含功能需求、非功能需求、架构设计、实施计划
- 项目 README
- 已验证的技术事实清单（打开成本、索引吞吐、大文件偏移运算等）
- **GUI 开发模式调查报告**（[research/gui-mode/GUI-DEV-MODE.md](research/gui-mode/GUI-DEV-MODE.md)），含选型结论、5 个待验项、第一周 spike 顺序
- **可复跑的启动基准**（[research/gui-mode/probes](research/gui-mode/probes)）：5 个探针 + 一键脚本 + 原始数据
  - 口径：进程创建 → 首帧提交，只算进程内部
  - 本机基线（30 次/探针，中位数）：纯 Win32+GDI 54.4 ms、分层启动（先像素）48.0 ms、winit+D3D11 327.5 ms

### 设计决策
- **R4：行号存「全局绝对行号」，不存区域相对行号**。两级查询会混着用（有 L2 时扫 ≤ 1 MiB、
  没有时扫 ≤ 64 MiB）。若存相对行号，「L2 锚点的基准是哪个 L1 锚点」这条隐含依赖必须在
  每个查询点被记住一次 —— 漏一次就是几十万行的偏差，且没有任何编译错误。绝对行号让每个
  锚点**自包含**
- **R4：L2 的行号基准必须与 L1 查询同一个起点**（`l1_anchor_byte_for`）。用「区域起点」作
  基准会多一层换算，那层只要与 L1 口径有半点差异（区域起点恰好落在行尾中间），两级就会差 1。
  实测踩过这个坑：`count(base, p) + count(p, off)` 与 `count(base, off)` 必须逐字节相等
- **R4：`\r\n` 的「完整」口径**。行尾占 `[首字节, 首字节+宽度)`，属于 `[start,end)` 的条件是
  **整条**落在范围内（`pos + eol <= end`）。这决定了「光标在 CRLF 中间」仍属于上一行；
  若按 `首字节 < end` 计数，所有 CRLF 中间位置的行号都会偏 1
- **R4：`Region` 的取消检查放在 4 MiB 步上，不是 64 MiB 区间上**。区间粒度太粗（1 GiB 只有
  16 个区间），取消延迟会是「一次 64 MiB 扫描」；4 MiB 步让最坏响应降到几毫秒
- **R4：状态栏刷新用 `WM_TIMER` 而不是「消息循环空闲点」**。实测踩过：索引 170 ms 建完，
  但窗口若完全空闲就没有任何消息，状态栏会一直停在 `≈ 行数计算中 31%` 直到用户碰它。
  定时器**只在索引未完成时**装（60 ms），完成即 `KillTimer` —— 空闲不烧 CPU 这条纪律仍成立
- **R4：后台线程不持有 `Document`**，只拿 `map_share()` 出来的独立映射器（共享文件句柄与
  文件代际、各自滑动窗口）。`Document` 留在 UI 线程，这是 `&mut` 独占的自然结果
- **R3：排版逻辑放 `crates/text` 而非 `shell`**。`layout`/`view` 要用宽度表、Tab 制表位与
  UTF-8 解码，这些都在 `text`；放进 `shell` 会让 `shell` 成为唯一能做排版的地方，
  基准也就测不到「首屏布局」的纯 CPU 成本（`benches/open` 现测 94 µs @ 1 GiB）。
  附带结果：`shell/view.rs` 里没有任何字符循环，它只把 `(x, y, &[u16])` 交给 GDI
- **R3：滚动/重绘一律用 `ExtTextOutW`，不用 `DrawText`**。GDI-ASSESSMENT §3.2：200 行
  逐行 `ExtTextOutW` 16.76 ms vs 一次 `DrawText` 多行 25.67 ms；且 `DrawText` 会做自己的
  换行/对齐，而列宽、Tab、CJK 宽度**已经在 `text` 里算过了**，让它再排一遍等于做两次
- **R3：中文回退交给 GDI，不引入纯 Rust 字体栈**。`lfCharSet=DEFAULT_CHARSET` +
  `ExtTextOutW` 走 font linking（复用 R2 的实测结论）。LEFTOVERS Q5 的
  fontique+`set_fallbacks` 路线是 T2+ 的备选，本阶段不用
- **R3：emoji 记 1 列**。终端多按 2 列画，但那依赖终端自身规则；GDI 给的是回退字体的
  自然宽度。若这里记 2 而屏幕上是 1，光标就会偏 —— 所以本阶段**不承诺 emoji 的精确列宽**，
  只保证不 panic、不崩溃。R6 引入 `unicode-width` 时只改 `char_width` 一个函数
- 文档结构采用分段映射 + 片段树，实现打开时间与文件大小的解耦
- 行索引采用两级稀疏锚点，兼顾内存与查询速度
- 全系统偏移统一为 64 位整数
- 语法高亮按视口处理，并设有每行时间预算与分级降级
- 扩展机制优先采用外部命令管道，避免插件影响启动时间
- **GUI 形态：自建 UI Shell**。生态调查确认所有现成编辑器控件（egui `TextEdit`、iced 文本控件、iced-code-editor、egui_code_editor）都强制持有连续字符串与自有行模型，与片段树冲突；`gpui 0.2.2` 因 7 个依赖在 crates.io 返回 404 而无法解析；Zed 的 `editor` crate 为 GPL-3.0-or-later
- **窗口：`winit` 精确锁 0.30.13**。0.31 仍为 beta（拆分子 crate、`Window`/`ActiveEventLoop` 改 trait、砍掉泛型 user event），且 `egui-winit 0.37` 与 `iced_winit 0.14` 均仍依赖 `^0.30`
- **文本栈：`harfrust` + `skrifa`**，替代已停在 2024-11 的 `rustybuzz`
- **启动策略：分层**。GDI 先出像素，D3D11 上下文延后；设备创建固定消耗约 241 ms（同进程第二次仍需 205 ms）
- **否决 `tree-sitter`**：硬依赖 `cc`（C 编译器），破坏 NFR-4.1
- **否决 `d3d11` crate**：其 `present()` 吞掉 `Err`，设备丢失会被静默忽略

### 第二阶段调查（自建 UI 未决问题）
- **报告**：[Q-INVESTIGATION.md](research/gui-mode/Q-INVESTIGATION.md)，验证 4 个开放问题，其中 2 条结论被推翻
- **探针**：`q2_d3d11_link`（链接方式）、`q3_winit_show` + `q3b_show_internals`（可见化成本）、`q4_devattr`（设备创建归因）、`pe_imports.mjs`（导入表读取）
- **脚本**：`run_q.ps1` 跑开放问题矩阵，与 `run_all.ps1`（基线）分离
- **数据**：`data/q-20261123_221705.*`，15 组 × 30 次

### 被推翻的第一阶段结论
- **设备创建「每次都要付 205 ms」→ 区分场景**：并发创建 **29.70 ms**，释放后重建 **184.88 ms**。真实场景（关窗再开）属于后者
- **`DXGI_ADAPTER_FLAG_SOFTWARE` 把 RTX 3090 标成 software → 撤销**：是探针 vtable 序号错误（用 12，应为 10）读到垃圾，真实值为 `false`

### 第二阶段关键发现
- **WARP 设备创建 5.39 ms vs 硬件 265.52 ms（49 倍）**：为「首帧用 WARP、硬件后台热切换」提供了可行路径
- **winit `set_visible` 的 ~100 ms 已归因**：与主题探测无关（显式 Dark 仍 100.54 ms），约 40 ms 为一次性初始化（同进程第二窗口 38.88 ms），余下每次都要付
- **决定性数据：T1 ≤ 60 ms 只能走原生 Win32**——原生建窗+可见 31.64 ms，winit 路径 189.50 ms
- **D3D11 导入表对首帧无影响**（±3 ms 噪声内），但决定 250 ms 由谁付（static 30.83 vs dynamic 282.14 的设备创建）

### 第三阶段（R2 实测）
- **`ShowWindow` 的显示命令差 10 倍，且这一条直接决定 T1 达标与否**：
  `SW_SHOW`（会激活）≈ **100–110 ms**，`SW_SHOWNOACTIVATE` ≈ **9–14 ms**，
  `SetWindowPos(SWP_SHOWWINDOW|SWP_NOACTIVATE)` ≈ 9–16 ms（同机、同序列、每组 3 次）。
  激活要等前台窗口让出前台权并让 DWM 重排 z 序，那段时间不在我们的代码里。
  **R2 因此取 `SW_SHOWNOACTIVATE` 为默认**：编辑器由命令行拉起，不需要抢前台。
- **T1 两种启动顺序（本机，`benchdata/s1g.bin`，各 20 个新进程）**：

  | 顺序 | T1 p50 | T1 min | T1 p90 | 到 ShowWindow p50 | 到首帧绘制 p50 |
  |---|---:|---:|---:|---:|---:|
  | `eager`（先映射再显示，SPEC §6.1，**默认**） | **52.5 ms** | 35.6 ms | 68.0 ms | 29.9 ms | 39.8 ms |
  | `lazy`（先显示再映射，调研报告口径） | **53.0 ms** | 47.0 ms | 56.4 ms | 33.7 ms | 43.4 ms |

  两种顺序的 p50 只差 0.5 ms —— **把 253 µs 的文件映射放进首帧路径，代价测不出来**。
  差异体现在分布形状上：`eager` 的 min 更低（35.6 vs 47.0，早开始映射让页缓存在 Show 之前预热），
  而 `lazy` 的 p90 更稳（56.4 vs 68.0）。R2 默认取 `eager`，因为它符合 SPEC §6.1 的顺序。
- **进程创建开销的交叉验证**（同机 30 次，.NET `Stopwatch` 包住 `Process.Start`+`WaitForExit`）：
  - `editor --version`（只打印一行就退出）：p50 **35.78 ms**、min 32.35 ms → 这就是「进程创建 → main → 退出」的地板
  - `editor --quit-after-first-frame s1g.bin`（完整窗口路径）：p50 **99.98 ms**、min 80.03 ms
  - 两者之差 64.2 ms 里含窗口路径的 T1（≈52 ms）+ 退出清理。因此
    **T1 真值 ≈ 进程内读数（52.5 ms）+ 进程创建（≈15–35 ms）**，与 `--version` 地板的量级一致；
    本报告的 T1 口径与 `research/gui-mode` 全部探针相同（只算进程内部），可直接对照其 54–56 ms。
- **中文渲染的直接证明**：状态栏用 `Microsoft YaHei UI` 按名请求（`CreateFontIndirectW`，
  不枚举字体），`ExtTextOutW` 返回成功且 `GetTextExtentPoint32W` 报 **196 px / 42 个 UTF-16 码元**
  （宽度 > 0 说明字形真的被解析）。截图：
  [整窗](research/gui-mode/data/shots/r2-window-final.png)（28.9 KB）、
  [状态栏 4× 放大](research/gui-mode/data/shots/r2-statusbar-zoom.png)（5.3 KB）——
  肉眼可读 `s1g.bin — 1,073,741,824 字节 · 结构 · T1 53 ms`，
  **「字节」「结构」均为完整汉字字形，不是豆腐块**，且可见 ClearType 次像素渲染。
  复现：`pwsh -File research/gui-mode/shot.ps1 -File benchdata\s1g.bin`。
- **`CW_USEDEFAULT` 的两个坑（都在 R2 踩到）**：
  ① 四个参数全默认时本机交付 1920×1445 的客户区（几乎整屏），而合成成本与面积成正比；
  ② `CW_USEDEFAULT` 走系统**层叠**摆放，每启动一次就右下移一点（实测 245/343/392），
  基准与截图反复启动时窗口会漂到屏幕右下、底部被裁。故改为显式 1280×620 + 常量坐标 (80,40)。

### 仍未完成
- 设备创建 265 ms 的**异机复测**（唯一剩下的解释是 NVIDIA 驱动/预览版系统特有）
- **CJK + emoji 字形回退与首次排版耗时**（fontique vs DirectWrite）——自建文本层唯一没有答案的部分
- WARP 首帧方案可行性（swapchain 能否在设备切换时不重建窗口）

### 待办/待验
- 首帧指标口径需重新定义（80 ms 是总预算，非业务预算），见 [GUI-DEV-MODE.md §6.1](research/gui-mode/GUI-DEV-MODE.md)
- ~~设备创建原因未定位~~ → 已定位为硬件驱动实例初始化；待**异机复测**排除「本机驱动特有」
- ~~winit `set_visible` 贵 70 ms 原因未定位~~ → 已归因，见 [Q-INVESTIGATION.md §2](research/gui-mode/Q-INVESTIGATION.md)
