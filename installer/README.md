# ProjectDocs 安装程序

生成 ZIP 安装包，解压后双击 `install.cmd`。无需管理员权限，也不依赖 Inno Setup、NSIS、IExpress 或额外 .NET 组件。

## 构建

在仓库根目录运行：

```powershell
pwsh -NoProfile -File installer\build-installer.ps1
```

已构建 `target\release\editor.exe` 时可跳过编译：

```powershell
pwsh -NoProfile -File installer\build-installer.ps1 -SkipBuild
```

产物（同时包含 README、详细功能说明、用户手册与截图、CHANGELOG 和双许可证）：

- `dist\ProjectDocs-<版本>-win64-Setup.zip`：当前用户安装版；
- `dist\ProjectDocs-<版本>-win64.zip`：不写注册表的便携版；
- `dist\SHA256SUMS.txt`：两个 ZIP 的 SHA-256；
- 对应解压目录及 `RELEASE.txt`：版本、源码提交与签名边界。

正式发布与 GitHub 上传步骤见 [../docs/RELEASE.md](../docs/RELEASE.md)。

## 安装与覆盖升级

解压 ZIP，双击其中的 `install.cmd`。也可在解压目录静默安装：

```powershell
& '.\install.cmd' /Q
```

固定安装到：

```text
%LOCALAPPDATA%\Programs\ProjectDocs
```

重复运行安装程序会替换程序文件、更新 `pdc` 命令和快捷方式，不会删除 `%LOCALAPPDATA%\ProjectDocs` 下的用户设置和日志。安装前若编辑器正在运行，会提示先保存并关闭文档。

`pdc <目录>` 启动后返回命令行；`pdc --wait <目录>` 等待窗口关闭。路径含空格时加引号，例如 `pdc "D:\work space"`。修改用户 `PATH` 后需要新开终端。

安装后创建：

- 当前用户 `PATH` 中的安装目录与 `pdc` 命令；新终端可直接运行 `pdc .`（类似 VS Code 的 `code .`），也可继续使用 `editor .`；重复安装不会重复添加；
- 文件夹与目录背景的「使用 ProjectDocs 查看」右键入口，命令通过 `%V` 传递目录；
- 常见文本/代码扩展名的 ProjectDocs 默认关联与 `OpenWithProgids` 选项，双击即可打开；
- 桌面 `ProjectDocs` 快捷方式；
- 开始菜单 `ProjectDocs` 快捷方式；
- Windows“已安装的应用”中的 ProjectDocs 卸载入口。

## 卸载

可从 Windows“已安装的应用”卸载，也可运行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass `
  -File "$env:LOCALAPPDATA\Programs\ProjectDocs\uninstall.ps1"
```

卸载只删除本安装器添加的 PATH/注册值、程序文件、快捷方式和卸载注册项，并恢复安装前的默认关联；用户后来自行改掉的关联不会被卸载器覆盖。其它值、用户文档、设置和日志均保留。安装目录中若存在额外用户文件，会保留目录而不是递归删除。

Windows 8 及以上版本可能已有受系统保护的 `UserChoice` 默认应用记录，安装器不会伪造或破坏该记录。若双击仍由旧应用打开，请在 Windows“默认应用”设置中选择 ProjectDocs；安装器已注册各扩展名的打开能力。

签名与 MOTW 边界不变：当前发行包没有 Authenticode 签名；首次运行网上下载文件的 Windows 安全提示与安装器无关，详见用户手册。

## 无真实系统写入的验收

先构建 release，然后运行：

```powershell
pwsh -NoProfile -File installer\test-install.ps1
```

测试在 `.pdc-tmp` 中模拟用户 PATH 和注册表，执行安装 → 新进程 `editor .` 与 `pdc <含空格目录>` → 覆盖升级 → 卸载；同时覆盖 `--wait`、预先存在的 PATH/ProgID、非递归目录清理。子进程的 `LOCALAPPDATA` 也指向测试目录，不写真实用户配置。
