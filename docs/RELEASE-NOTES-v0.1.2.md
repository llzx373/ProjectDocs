# ProjectDocs v0.1.2

设置项 `auto_indent` 正式接线（终于有开关可关掉 `Enter` 自动缩进），并把「落盘模式」这个
说了但没做的名字从界面上去掉。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.2-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、PATH、文件关联与文件夹右键入口 |
| `ProjectDocs-0.1.2-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

系统要求：**Windows 10 1809+ / Windows 11 x64**。从 0.1.0 / 0.1.1 升级：解压新的 Setup
ZIP 再运行 `install.cmd` 覆盖安装即可，设置、会话与文件关联保留。

## 本版变更

### `auto_indent` 接线：`Enter` 自动缩进现在可以关

之前 `Ctrl+,` 设置页里 `auto_indent` 标着「未接线」，而 `Enter` 自动缩进其实**一直是开着的**
—— 用户能看到它、却关不掉。现在：

- 设置页「编辑器」分类里 `auto_indent` 可改（`←→` 切换开/关、`Backspace` 恢复默认），
  来源一栏如实显示它是默认值还是来自 `settings.txt`；
- 关掉之后 `Enter` **只换行、不带缩进**（不复制行首空白、不按括号加一级、不做闭括号回退）；
- **改完立即生效**（下一次 `Enter` 就按新值算），并写回
  `%LOCALAPPDATA%\ProjectDocs\settings.txt`，重启后保持。

### 「落盘模式」不再挂在界面上

`> 2 GiB` 的文件状态栏原本显示 `[落盘模式]`，但代码里**没有任何落盘路径**（超大文件仍是
mmap + 有界读取），而 `--help` 的「还没有的功能」里同时列着「落盘模式」未实现 —— 同一句话
两处自相矛盾。现在标记改成 **`[超大文件]`**，只陈述「这个文件很大」这一个能确定的事实；
`--help` 仍然如实说明落盘模式未实现，README 与用户手册也据实标注。

真正落盘仍是未实现项（接口要和撤销栈一起设计）。分类判据（2 GiB 阈值）没有变。

## 验收状态

- `cargo build --release`：**零警告**；`cargo test --workspace`：**全绿**。
- 新增断言：`autoindent::with_the_switch_off_enter_inserts_only_the_eol`、
  `editor::enter_with_auto_indent_off_inserts_a_bare_newline`、
  `app::settings_edit_auto_indent_toggles_the_enter_behavior_and_persists`、
  `conformance::spill_flag_states_the_size_and_never_claims_a_spill`。
- `docs/verify-cursors.ps1`：真窗口 18 项光标语义断言仍全部符合期望。
- 安装器沙箱验收：安装 → 新进程 `editor .` → 覆盖升级 → 选择性卸载。

## 已知边界

与 0.1.1 相同（RE2 子集正则、轻量符号树、跨文件替换逐文件原子、黑白打印、无 Authenticode
签名、T3 启动时延本机仍在 120 ms 预算之上等）。完整清单以用户手册与 README 为准。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.2-win64.zip -Algorithm SHA256
Get-FileHash .\ProjectDocs-0.1.2-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
