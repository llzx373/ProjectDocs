# ProjectDocs v0.1.0

首个公开 GitHub Release。ProjectDocs 是面向 Windows 的原生大文件阅读器与文本编辑器，适合阅读 AI 工作区中的代码、Markdown 文档和日志。

![工作区与预览](https://raw.githubusercontent.com/llzx373/ProjectDocs/main/docs/images/fig-25-workspace-preview.png)

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.0-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、PATH、文件关联与文件夹右键入口 |
| `ProjectDocs-0.1.0-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

系统要求：**Windows 10 1809+ / Windows 11 x64**。主程序无需 .NET 或 VC++ 运行库；WebView2 仅用于 Markdown/HTML 预览，缺失时回退自绘预览。

## 本版能力

- 有界位置读取与后台行索引，面向超大文本文件；
- 工作区文件树、多根目录、快速打开、项目搜索、最近文件与多标签；
- 默认安全只读，可显式解锁编辑；撤销重做、多光标、列选择与分层保存；
- 普通/正则查找替换、选区搜索、Find All、书签和可预览的跨文件替换；
- Markdown 大纲与折叠、代码符号树、语言折叠、HTML/Markdown 预览及纯预览页；
- 语法高亮、五套主题、VS Code `tokenColors` 导入、主题导出；
- 双视图、同步滚动、软换行、minimap、缩放、全屏和专注模式；
- 会话恢复、命名会话、外部改动重载、崩溃备份与诊断；
- 系统打印、通过「Microsoft Print to PDF」输出 PDF、文件摘要；
- `--diff`、行区间读写、选区管道、JSON 输出等脚本/AI 接口；
- 当前用户安装、覆盖升级与选择性卸载，安装器沙箱验收。

完整操作说明和真实界面截图见 [用户手册](https://github.com/llzx373/ProjectDocs/blob/main/docs/USER-MANUAL.md)，详细变更见 [CHANGELOG](https://github.com/llzx373/ProjectDocs/blob/main/CHANGELOG.md)。

## 快速开始

```powershell
# 安装版：解压 Setup ZIP 后
.\install.cmd

# 新开一个终端
editor .
editor README.md
editor --edit README.md
```

工作区默认只读。修改文件前，请使用「文件 → 允许编辑」或 `--edit`。如果双击文件仍由旧应用打开，请通过「打开方式 → 选择其他应用 → ProjectDocs → 始终」更新 Windows 的用户选择。

## 已知边界

- 发行包**没有 Authenticode 签名**，首次运行可能出现 Windows/SmartScreen 提示；请从本 Release 下载并核对哈希。
- 正则是 RE2 子集，不支持环视、反向引用与 Unicode 属性类。
- 代码符号树是轻量解析，不是 LSP；自绘预览与 WebView2 的格式和滚动同步能力不同。
- 跨文件替换逐文件原子写入，没有跨文件事务，也不能整体撤销。
- 打印为黑白、长行不折行；PDF 使用系统打印机，不是内置 PDF 导出器。

更多限制均以用户手册和 README 中的完整清单为准。

## 验收状态

- Release 构建零警告；`cargo test --workspace --locked`：**2747 passed / 0 failed**。
- 安装器沙箱验收通过：安装 → 新进程 `editor .` → 覆盖升级 → 选择性卸载。
- **已知性能未达项**：本机 2026-12-04 的 `run.ps1 -Verify` 中，功能与基准检查通过，但 T3（启动到可输入）重复测量约 **104–193 ms**，部分样本超过既有 **120 ms** 预算，因此本次不能宣称完整 `-Verify` 通过。该问题需要在后续性能修复中处理，未通过放宽阈值规避。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.0-win64.zip -Algorithm SHA256
Get-FileHash .\ProjectDocs-0.1.0-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

许可证：[MIT](https://github.com/llzx373/ProjectDocs/blob/main/LICENSE-MIT) OR [Apache-2.0](https://github.com/llzx373/ProjectDocs/blob/main/LICENSE-APACHE)。
