# ProjectDocs v0.1.8

这一版修一个会让窗口突然卡死并被 Windows 关闭的输入路径缺陷：
**在普通窗口里打开文件后，输入普通字符/空格/标点不再自锁死**。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.8-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、`pdc` 命令、PATH、文件关联 |
| `ProjectDocs-0.1.8-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

从旧版升级：解压新的 Setup ZIP，运行 `install.cmd` 覆盖安装。设置、会话、日志与已有
用户文件保留。

## 修了什么

### 输入普通字符时窗口不再卡死

**现象**：在普通窗口里打开文件后输入小写字母、空格，或 `Shift+;` 打出的 `:`，窗口
会突然不再响应，并被 Windows 判成 `Application Hang` 关闭；事件日志是 `AppHangB1`。
有时重开不输入又正常，容易误以为和打开文件或某个组合键有关。

**根因**：`WM_CHAR` 的字符去向判断在外层 `with_cell` 已经持有全局 `CELL` 锁时，
又调用了 `findall_open()`；`findall_open()` 自己也会 `with_cell`。`CELL` 是不可重入的
`std::sync::Mutex`，主线程于是永久等待自己。该调用在加入 Find All 时引入。

**修法**：新增 `window_char_route()`，在同一个 `CELL` 临界区里一次性从 `AppState`
快照读取全部面板判据（结果列表、命令面板、Find All、项目搜索等），不再调用会再次
锁 `CELL` 的谓词；`wnd_proc` 的 `WM_CHAR` 分支改用该函数。测试构建的 `with_cell`
同时增加重入哨兵，以后同类回归会立即失败而不是挂死测试进程。

### 附带

- 新增回归用例 `window_char_route_reads_findall_without_reentering_cell`，覆盖普通
  模式、Find All 面板打开、纯预览隐藏左侧栏三种情况。
- 用修复前/后的可执行文件做过端到端对照：旧版收到真实按键 `s` 产生的 `WM_CHAR`
  后立即不再响应；修复版在真实按键及连续空格、字母、`:` 的 `WM_CHAR` 下全程保持
  响应，并正常退出。

## 已知残留（与 0.1.7 相同，不是本次崩溃类型）

- 实时重载的每秒 `stat` 与「干净文档自动重载」仍在主线程；路径挂在已失效的网络共享
  上时，第一次 `metadata()` 仍可能长时间阻塞。
- WebView2 预览首次创建、输入法的同步 COM 调用同样是主线程阻塞点，量级通常 1–2 秒。

## 验收

- `cargo test --workspace --locked`：全工作区测试（含新增回归用例）。
- `cargo build --release --locked`：零警告。
- `installer\test-install.ps1`：安装、`pdc`、覆盖升级、选择性卸载的沙箱验收。
- 覆盖安装后，用真实窗口脚本向安装版连续投递真实按键和 `WM_CHAR`，确认全程
  Responding、正常关窗退出、无 hang 报告。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.8-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
