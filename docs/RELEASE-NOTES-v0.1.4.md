# ProjectDocs v0.1.4

这一版让安装后的入口更简单：在 Windows 命令行执行 **`pdc .`**，就能像 VS Code 的 `code .` 一样打开当前目录。同时加入帮助菜单与 F1 用户手册，并修复文件树、脚本高亮、长文档滚动条和短文档 minimap 的交互问题。

根 README 也已重新整理，优先说明软件用途、核心优点和限制；完整能力表、实测与技术细节移入 `docs/FEATURES.md`。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.4-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、`pdc` 命令、PATH、文件关联与目录右键入口 |
| `ProjectDocs-0.1.4-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

系统要求：**Windows 10 1809+ / Windows 11 x64**。主程序不需要 .NET 或 VC++ 运行库；WebView2 仅用于 Markdown/HTML 预览，缺失时回退自绘预览。

从旧版升级：解压新的 Setup ZIP，运行 `install.cmd` 覆盖安装。设置、会话、日志与已有用户文件保留。安装后**新开终端**即可使用：

```bat
pdc .
pdc "D:\work space"
pdc --wait .
```

原 `editor .` 入口继续可用。

## 本版新增与修复

### `pdc` 命令行入口

- 安装器新增 `pdc.cmd` 并配置当前用户 PATH；`pdc .` 或 `pdc <目录>` 直接打开工作区。
- 支持带空格的路径和全部现有编辑器参数；`--wait` 等待窗口关闭。
- 覆盖升级会更新命令，卸载会清理命令及本安装器添加的 PATH。

### 帮助入口

- 菜单栏新增「帮助」：用户手册、键盘快捷键和关于 ProjectDocs。
- `F1` 打开用户手册；「键盘快捷键」直接定位到手册对应章节。
- 三个入口也加入命令面板，与其他命令共用分派路径。

### 交互与显示修复

- 修复文件树点击后的选区状态与脚本高亮中断问题。
- 修复长文档拖动滚动条时中途停止的问题。
- 修复短文档 minimap 的滚动映射。
- 文件树仍支持多选与批量删除；批量结果明确显示成功数、失败数和原因。

## 自上一个 GitHub Release（v0.1.0）以来的主要更新

本包包含 v0.1.1、v0.1.2、v0.1.3 的全部变更，主要包括：

- 修复菜单、弹出层和候选列表的鼠标指针语义，并清理测试构建警告。
- 设置项 `auto_indent` 正式接线，可立即关闭或恢复 `Enter` 自动缩进并持久化。
- 超大文件状态如实显示 `[超大文件]`，不再把尚未实现的落盘模式写成已交付。
- 文件树补齐 `.gitignore`、过滤、排序、当前文件定位、新建、重命名、删除、多选和批量删除。
- 重命名打开中的文件后，保存目标、未保存编辑和撤销栈保持正确。
- 安装器覆盖升级与选择性卸载更完整，新增真实沙箱端到端验收。

## 已知限制

- 这是大文件阅读器与轻量编辑器，不是带 LSP、调试器和扩展市场的完整 IDE。
- 正则支持 RE2 子集，不支持反向引用、环视与 Unicode 属性类。
- 真正的落盘模式尚未实现；超过 2 GiB 只做分类标记。
- 主题导入仅支持 VS Code `tokenColors` JSON/JSONC，不支持 `tmTheme`，且导入只临时生效。
- 跨文件替换逐文件原子执行，不提供跨文件整体事务或整体撤销。
- 打印为黑白；PDF 使用系统「Microsoft Print to PDF」。
- **T3 启动预算本机仍未达标**：v0.1.4 三次复测为 136.9–139.8 ms，旧版同条件为 134.1–143.5 ms，均超过 120 ms 预算；本次没有调整阈值或测量口径。
- 发行包暂无 Authenticode 签名，Windows 可能显示「未知发布者」。请核对下方 SHA-256。

完整功能与边界见包内 `docs/FEATURES.md` 和 `docs/USER-MANUAL.md`。

## 验收

- `cargo test --workspace --locked`：全工作区测试。
- release 构建、安装器沙箱测试：安装、`pdc .`、带空格目录、`--wait`、覆盖升级与卸载。
- 最终 Setup ZIP 在隔离目录中执行真实窗口打开验收。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.4-win64.zip -Algorithm SHA256
Get-FileHash .\ProjectDocs-0.1.4-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
