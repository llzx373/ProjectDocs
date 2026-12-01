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

产物：

- `dist\ProjectDocs-<版本>-win64-Setup\`：可直接运行的安装目录；
- `dist\ProjectDocs-<版本>-win64-Setup.zip`：用于复制和分发。

## 安装与覆盖升级

解压 ZIP，双击其中的 `install.cmd`。也可在解压目录静默安装：

```powershell
& '.\install.cmd' /Q
```

固定安装到：

```text
%LOCALAPPDATA%\Programs\ProjectDocs
```

重复运行安装程序会替换程序文件并更新快捷方式，不会删除 `%LOCALAPPDATA%\ProjectDocs` 下的用户设置和日志。安装前若编辑器正在运行，会提示先保存并关闭文档。

安装后创建：

- 桌面 `ProjectDocs` 快捷方式；
- 开始菜单 `ProjectDocs` 快捷方式；
- Windows“已安装的应用”中的 ProjectDocs 卸载入口。

## 卸载

可从 Windows“已安装的应用”卸载，也可运行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass `
  -File "$env:LOCALAPPDATA\Programs\ProjectDocs\uninstall.ps1"
```

卸载只删除安装目录、快捷方式和卸载注册项，不删除用户文档、设置和日志。
