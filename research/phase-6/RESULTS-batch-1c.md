# 阶段六批次 1c 成果 —— 三个用户可见缺陷：启动黑窗 / 最大化排版错位 / 标题栏拖不动

> **一句话结论**：三条都不是「配置问题」，而是三条真缺陷，各自的根因都在**窗口层**
> （PE 子系统、`WM_NCCALCSIZE`、`WM_NCHITTEST`）。三条都已修，且**每条都有一份
> 真窗口取证**（截图 + 探针输出），不是只跑单元测试。
>
> 本文只写「怎么发现的、量到了什么、修完变成什么」。设计理由写在代码的模块文档里
> （`console.rs` / `motw.rs` / `chrome::drags_window` / `app::maximized_client_rect`）。

## 0. 三个症状与三条根因（一览）

| # | 用户看到的 | 真根因 | 落点 |
|---|---|---|---|
| 1a | 启动时多出一个**黑色命令行窗口**（一直挂着） | 进程是**控制台子系统**（PE subsystem = 3），`conhost` 在 `main` 之前就建好了窗口 | `main.rs` 的 `windows_subsystem` + `console.rs` |
| 1b | 启动时弹「**打开文件 - 安全警告**／发布者：未知发布者」 | exe 带 `Zone.Identifier` 数据流（网络来源标记），弹窗发生在**进程创建之前** | `motw.rs`（自愈）+ `RELEASE.txt`（打包） |
| 2 | 拖窗口 / **最大化**之后排版全乱（只剩左上角一块内容，其余全黑） | `WM_NCCALCSIZE` 里用 `GetWindowRect` 算最大化内缩，而**那一刻它是旧窗口矩形** → 客户区被推到窗口之外 | `app::nccalc` / `app::maximized_client_rect` |
| 3 | **标题栏拖不动**窗口（只有最左边 8 px 能拖） | 标签区在单文档时铺满整条标题行，而 `Hit::Tabs` 一律返回 `HTCLIENT` | `chrome::drags_window` + `app::nchittest` |

## 1. 启动黑窗（问题 1a）

### 1.1 取证：它真的存在，而且盖住半屏

探针（`EnumWindows` 枚举该 pid 的全部顶层窗口）：

```text
hwnd=4264704 class=ConsoleWindowClass visible=True rect=(392,392)-(2372,1453)
  title=F:\srcs\ProjectDocs\target\release\editor.exe
```

### 1.2 「藏起来」试过三种，全都不行

同一个探针改测「窗口可见的总时长」（0.28 ms 采样一次，2 s 窗口）：

| 做法 | 窗口仍然可见 | 首次可见时刻 |
|---|---|---|
| 在 `main` 里 `ShowWindow(SW_HIDE)` | ≈134 ms | 305 ms |
| 每 12 ms 重藏一次 | ≈79 ms | 286 ms |
| `FreeConsole()` | ≈76 ms | 413 ms |

**为什么藏不掉**：`conhost` 在进程启动后 ≈300 ms 才把窗口显示出来 ——
那时我们的 `main` 早就跑完了。所以「藏」只能缩短闪烁，不能消除。

### 1.3 修法：GUI 子系统 + 借父控制台

- PE 子系统 3 → **2**（`#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]`）。
  `not(test)` 不能少：`cargo test` 会把这个 bin 编成测试 harness，GUI 子系统的
  测试进程没有控制台，输出会全丢。
- 标准流在 `main` 第一行按 `console::stdout_kind()` 的结论处理，四种启动方式：

| 启动方式 | 实测 `kind` | 计划 | 结果 |
|---|---|---|---|
| 资源管理器双击 | `missing` | `AttachParent`（失败）→ 接 `NUL` | 无黑窗、无 panic |
| `cmd` / PowerShell 直接敲 | `console` | `AttachParent` → `CONOUT$` | 文字照常 |
| `editor > out.txt` | `disk` | `Keep` | 文件里就是输出 |
| `editor \| more` | `pipe` | `Keep` | 管道照常 |

### 1.4 修完的实测

```text
pid=53052  --- 该进程的全部顶层窗口：
  hwnd=10356884 class=ProjectDocsMainWindow visible=True rect=(80,40)-(1104,680)
  hwnd=4264704  class=IME                  visible=False
ConsoleWindowClass = 不存在
PE subsystem = 2
```

命令行输出实测（同一个 exe）：

```text
cmd /c "editor.exe --version"          → ProjectDocs editor 0.1.0 / platform: windows
editor.exe --version > out.txt         → 文件内容正确
& editor.exe --version | Out-String    → 正确捕获
$x = & editor.exe --version            → 空（PowerShell 对 GUI 程序不等）
```

最后一条是**代价**，如实记在 README 的「双击启动 vs 命令行启动」一节：
PowerShell 判「要不要等子进程」看的是 PE 子系统位。要捕获输出就用管道消费者
（`| Out-String`）或 `cmd /c`；`run.ps1` 的 T3 与大纲探针两处已按此改写。

### 1.5 T3 没有被这条改动弄坏

```text
--json --startuptime --quit-after-first-message sample\hello.md
  → t3_measured=true  t3_us=52370  marks.input_ready=52370   （两者相等 = 口径没变）
```

## 2. 最大化后的排版错位（问题 2）

### 2.1 取证：客户区被推到窗口之外

诊断打印（`WM_NCCALCSIZE` 进分支那一刻）：

```text
debug_nccalc: win=1600x1000@(60,40) work=3840x2064@(0,0)
              d=(-1120,-532)  rgrc0_before=(-12,-12,3852,2172)
```

`d` 是旧公式 `(窗口 − 工作区) / 2` 算出的内缩量 —— **负数**。于是客户区原点落在
窗口坐标 `(-1108, -520)`：屏幕上只剩客户区右下那一块。

截图（`3864×2184` 的窗口，200% DPI）：

```text
左上 2720×1531 一块底色 + 一条蓝色状态栏（y=1476..1543），其余全黑
```

那 2720×1531 正是「窗口 3864×2184 减去客户区被推走的 (-1108,-520)」之后再被
窗口右/下缘裁掉的结果 —— 一个像素都对得上。

### 2.2 修法：客户区 = 工作区（不依赖窗口矩形）

- `maximized_client_rect(work, proposed)`：提议矩形**盖住工作区**才把客户区收进
  工作区，否则客户区 = 整窗（这条同时修掉「`IsZoomed` 与窗口矩形互相矛盾」的坏状态）。
- `WM_SIZE` 里加一条**自愈**：`modern` 下若「客户区 > 窗口」或「未最大化时客户区 ≠
  窗口」，补一次 `SetWindowPos(SWP_FRAMECHANGED)` 让系统重算一次 NC 区。

自愈前后的实测（对一个最大化窗口做 `SetWindowPos(1200×800)` —— 真实用户碰不到，
但它能造出「客户区 3840×2064 装进 1200×800 窗口」的坏状态）：

```text
修前：[3-dragged-out-1200x800] window=1200x800 client=3840x2064   ← 排版错位
修后：[3-dragged-out-1200x800] window=1200x800 client=1200x800     ← 自愈
```

### 2.3 修完的实测（真实用户路径）

| 操作 | 窗口 | 客户区 | 截图 |
|---|---|---|---|
| 初始 | 1024×640 | 1024×640 | 标题行 + 正文 + 状态栏，逐像素正常 |
| 拖到 900×600 | 900×600 | 900×600 | 正常 |
| 拖到 1600×1000 | 1600×1000 | 1600×1000 | 正常 |
| **最大化** | 3864×2184 @ (-12,-12) | **3840×2064 = 工作区** | 整屏内容，状态栏贴工作区底边 |
| 还原 | 1600×1000 | 1600×1000 | 正常 |
| 再最大化 | 3864×2184 | 3840×2064 | 正常 |
| `Win+←`（系统吸附） | 1920×2064 @ (0,0) | 1920×2064 | 正常（`IsZoomed=false`） |

## 3. 标题栏拖不动（问题 3）

### 3.1 取证：整条标题行只有 8 px 能拖

`WM_NCHITTEST` 探针（`--chrome=modern`，200% DPI，客户区 1024×640；
`2 = HTCAPTION`（可拖）、`1 = HTCLIENT`）：

```text
修前：y=20..58（整条标题行）  x=10 → HTCAPTION   x=100…974 → HTCLIENT
修后：y=20..58（整条标题行）  x=10…724 → HTCAPTION   x=774/874/974 → HTCLIENT（三个窗口控件）
```

原因：单文档不画槽位（PLAN §2.3.1），标签区 `rects.tabs` 铺满整条标题行，而
`chrome::hit` 对「标签区」一律返回 `Hit::Tabs`，`nchittest` 又把 `Tabs` 判成
`HTCLIENT` —— 于是**用户眼里的一整条标题栏里只有左边 8 px 的边距能拖**。

### 3.2 修法

`chrome::drags_window(hit, on_tab)`：`TitleBlank` 恒可拖；`Tabs` **只在真的指着标签
时**才是控件，否则也是可拖区。`on_tab` 由 `tabbar::hit_test(&tabs_last_layout, …)`
给出 —— 与点击命中用**同一个布局值**。

### 3.3 修完的实测（真实鼠标手势，`mouse_event` 注入）

```text
[0-start]                        window=1024x640 @ (80,40)
[2-after-drag]                   window=1024x640 @ (340,220)    ← 普通状态拖动窗口成功
[2-maximized]                    window=3864x2184 @ (-12,-12)  client=3840x2064
[3-after-drag-from-maximized]    window=1024x640 @ (757,199)    ← 从最大化拖出：还原 + 移动 + 排版正常
```

## 4. 安全警告弹窗（问题 1b）

### 4.1 取证：那个「证书/发布者」提示是文件的标记

```text
> Get-Item .\editor.exe -Stream *
Stream            Length
:$DATA            972800
Zone.Identifier       24
```

带这个流 + 经 `ShellExecute`（= 资源管理器双击）启动 → 附件管理器先弹
「打开文件 - 安全警告／发布者：未知发布者」，然后才创建进程。
**弹窗发生在我们的代码之前**，所以只能管「下次」。

### 4.2 修法（两条，缺一不可）

| 手段 | 覆盖 | 落点 |
|---|---|---|
| 启动时（首帧之后）删自己那份流 | 用户手里那份 exe：第二次起不再弹 | `motw::strip_self()` |
| 打包时 `Unblock-File` | 本机产出的发行包从不带这个流 | `RELEASE.txt` |

### 4.3 实测

造一个带流的副本、用 `CreateProcess` 启动（避开弹窗）、2.5 s 后看数据流：

```text
启动前：:$DATA, Zone.Identifier
运行中：:$DATA                      ← 自愈生效（文件本体完好，进程活着）
```

单测 `motw::tests::stripping_removes_a_real_stream_and_is_idempotent` 用真文件钉住
「删一次 → `Removed`，再删 → `Absent`，文件内容不变」。

## 5. 新增/加强的断言

| 断言 | 守什么 |
|---|---|
| `chrome::tests::the_empty_part_of_the_title_row_drags_the_window` | 标签区里的空白必须能拖窗口（批次 1b 正是这里拖不动） |
| `chrome::tests::a_real_tab_is_a_control_not_a_drag_handle` | 真标签不许变成拖动手柄 |
| `chrome::tests::buttons_and_chrome_bands_never_drag_the_window` | 三控件 / 菜单 / 工具栏 / 正文都不许拖 |
| `chrome::tests::classic_has_no_drag_handle_anywhere` | classic 下任何点都不是拖动区 |
| `app::tests::the_maximized_client_is_the_work_area_not_a_centered_inset` | 客户区 = 工作区，与窗口矩形无关 |
| `app::tests::a_zoomed_window_that_is_smaller_than_the_work_area_is_not_treated_as_maximized` | 「zoomed 但窗口很小」的坏状态要自愈 |
| `console::tests::*`（6 条） | 四种启动方式 → 三种计划的判据 |
| `motw::tests::*`（3 条） | 流路径拼法 + 真删 + 幂等 |

`cargo test --workspace`：**0 failed**（shell 837 passed / 1 ignored）。

## 6. 已知边界（如实）

1. **第一次双击仍会弹安全警告**：那个对话框在进程创建之前弹，程序抢不到前面。
2. **PowerShell 的 `$x = & editor …` 捕获不到输出**：GUI 子系统的直接代价。
   用 `| Out-String` 或 `cmd /c`。
3. **多显示器**：工作区仍取 `SPI_GETWORKAREA`（主屏）。最大化到副屏时客户区会按
   主屏工作区算 —— 与批次 0 记着的那条限制相同，未在本批次修。
4. **自绘标题栏仍是 opt-in**（`--chrome=modern` / `PDC_CHROME=modern`），缺省 `classic`
   —— 批次 6 才翻默认值。三条修复对两种模式都成立（classic 走 `DefWindowProcW`）。

## 7. 复跑方式

```powershell
# 1) 构建 + 全部测试
cargo build --release -p projectdocs-shell
cargo test --release -p projectdocs-shell
cargo test --workspace

# 2) PE 子系统（2 = GUI，3 = 控制台）
$b = [IO.File]::ReadAllBytes("target\release\editor.exe"); $pe = [BitConverter]::ToInt32($b,0x3C)
[BitConverter]::ToUInt16($b, $pe + 0x18 + 0x44)

# 3) 四种启动方式的输出
cmd /c "target\release\editor.exe --version"
target\release\editor.exe --version > .pdc-tmp\o.txt; Get-Content .pdc-tmp\o.txt
& target\release\editor.exe --version | Out-String

# 4) 真窗口：最大化 / 还原 / 拖动（截图落在 .pdc-tmp\winprobe\）
#    脚本见本次会话的 .pdc-tmp\win-probe.ps1 / drag-gesture2.ps1（工作区临时目录，不入库）
```
