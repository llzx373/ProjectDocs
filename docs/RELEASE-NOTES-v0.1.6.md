# ProjectDocs v0.1.6

这一版只做修复：**从终端启动后，关掉那个终端（或按 Ctrl+C）不会再让编辑器静默消失**；
写诊断日志再也不会因为管道断掉而杀掉进程；安装器不再污染真实的卸载登记。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.6-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、`pdc` 命令、PATH、文件关联 |
| `ProjectDocs-0.1.6-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

系统要求：**Windows 10 1809+ / Windows 11 x64**。主程序不需要 .NET 或 VC++ 运行库；
WebView2 仅用于 Markdown/HTML 预览，缺失时回退自绘预览。

从旧版升级：解压新的 Setup ZIP，运行 `install.cmd` 覆盖安装。设置、会话、日志与已有
用户文件保留。

## 修了什么

### 「窗口自己没了」——关终端 / Ctrl+C 会把编辑器杀掉

安装版用 `pdc .` 从终端启动时，编辑器为了能往终端写字会 `AttachConsole` 到那个终端，
从此成为它的**控制台成员**；而进程没有装任何控制台事件处理器，于是

- 关掉那个终端窗口 / 标签页 → Windows 直接结束进程；
- 在该终端按 `Ctrl+C` → 同上。

两者都是**静默**的：没有未保存确认面板、没有崩溃报告、也不写退出备份。实测（0.1.3）：

| 启动形态 | 关掉那个终端 |
|---|---|
| `start /b "" editor.exe`（旧 `pdc.cmd` 的写法） | 进程消失，`window.txt` / `ime.log` 均未改写 |
| `start /b "" editor.exe > out.txt` | 进程存活（没有挂上去） |
| 从无控制台父进程启动（= 双击快捷方式） | 无关（探针 `console=no`） |

**现在**：

- 开窗之后编辑器会**主动脱离**启动它的那个终端 —— 于是**任何方式**从终端启动
  （`pdc .`、`start /b`、`editor.exe foo.md`），关掉那个终端都不再影响它
  （与 VS Code 的 `code .` 同一个结果；`log\console.log` 里记 `detach ok=true`）。
- `pdc .` 的常态路径更早一步解耦：输出接 `NUL`，编辑器连终端都不挂。
- 万一它仍挂在某个控制台上（设了 `PDC_KEEP_CONSOLE=1`）：`Ctrl+C` 被吞掉，
  关终端 / 注销 / 关机则**先写退出备份再正常退出**，下次启动提示恢复，
  而不是内容凭空消失。

> 为什么不能只靠信号处理：Windows 的控制台事件里，`CTRL_C` / `CTRL_BREAK` 可以靠
> 返回 `TRUE` 让进程活下去，但 `CTRL_CLOSE`（关终端）**不行** —— 处理器返回后系统
> 照样结束进程，最多给约 5 秒。所以「关终端不死」的唯一办法是**不当那个控制台的成员**。

### 写诊断日志不再能杀进程

真实报告：`类型: panic`，`failed printing to stderr: 管道正在被关闭。(os error 232)`，
进程已跑 771 s。Rust 的 `println!` / `eprintln!` 在写失败时是 `panic!`，
配合发行配置的 `panic = "abort"` 就是「打一行日志就死」。
现在诊断走 `diagln!` / `diagf!`：写不进去就重挂到 `NUL` 并继续跑。

### 安装器不再污染卸载登记

`install.ps1` 以前绕过沙箱直接写真实注册表，一次沙箱验收就把卸载项改成了临时目录。
现在卸载项全部走沙箱感知的 `Set-PdcRegistryValue`。

## 已知限制

- 本次不动渲染、索引与搜索的既有边界（RE2 子集正则、轻量符号树、跨文件替换逐文件原子、
  黑白打印、无 Authenticode 签名）。
- **T3 启动预算本机仍未达标**（0.1.5 复测 136.9–139.8 ms，预算 120 ms），本版未改测量口径。
- 从终端启动时，`pdc .`（不带参数）不再把编辑器的诊断输出打到终端；需要看输出时用
  `pdc --wait .` 或直接运行 `editor.exe`。

## 验收

- `cargo test --workspace`：全工作区测试。
- 安装后实测：`pdc .` 启动 → 关掉该终端 → 编辑器存活，探针 `console=no`；
  人为挂在控制台上启动 → `Ctrl+C` 不退出、关终端会写备份并正常退出。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.6-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
