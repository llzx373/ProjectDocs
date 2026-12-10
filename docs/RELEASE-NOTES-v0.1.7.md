# ProjectDocs v0.1.7

这一版修「窗口卡住 → 被 Windows 判成未响应 → 直接关掉」这一类：
**转换保存格式时不再卡住**，**每次 `Alt+Tab` 也不再整棵树重读一遍**。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.7-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、`pdc` 命令、PATH、文件关联 |
| `ProjectDocs-0.1.7-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

从旧版升级：解压新的 Setup ZIP，运行 `install.cmd` 覆盖安装。设置、会话、日志与已有
用户文件保留。

## 修了什么

### 转换「保存为…格式」时窗口不再「未响应」

转换编码是在主线程上同步做的，以前只重画、不处理消息。Windows 的判据是「窗口约 5 秒
没处理过消息」——成立就标成「未响应」，这时用户一关，系统按 `Application Hang` 直接
结束进程（不写崩溃报告、也不写退出备份）。大文件加慢盘时这条路径就是几秒到几十秒。

现在转换过程中会持续把消息泵起来：窗口保持响应、进度条继续动、进度面板的「暂停 / 取消」
照常可用；编辑仍然要等转换结束（重入禁区没有松动）。

### 回到窗口不再整棵树重读

`tree.refresh_on_activate`（E18）以前是「回到窗口 = 全量重读所有根的所有已展开目录」，
同步、在主线程上。网络盘或超大目录上，一次 `Alt+Tab` 就是一次「未响应」。
现在限流到最少 3 秒一次；磁盘变化仍由 `ReadDirectoryChangesW` 那条路精确盯着
（只重读真正变了的根）。

### 附带

- 转换开始时记一条崩溃/卡死报告的「最近动作」（`convert.start`），出事能看出当时在转换。

## 已知残留

- 实时重载的每秒 `stat` 与「干净文档自动重载」仍在主线程；路径挂在已失效的网络共享上时，
  第一次 `metadata()` 仍可能长时间阻塞。彻底解决要挪到独立线程（下一版的结构性改动）。
- WebView2 预览首次创建、输入法的同步 COM 调用同样是主线程阻塞点，量级通常 1–2 秒。

## 验收

- `cargo test --workspace`：全工作区测试。
- 新增两条断言：`the_busy_pump_puts_wm_quit_back`（消息泵不许吃掉 `WM_QUIT`）、
  `the_activation_tree_reload_is_throttled`（限流判据）。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.7-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
