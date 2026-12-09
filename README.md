# ProjectDocs

**Windows 原生的大文件阅读器与轻量文本编辑器：打开 1 GiB 文件，也不用先等待全文加载。**

ProjectDocs 面向阅读 AI 生成的代码、Markdown 文档和大型日志。它只建立必要的结构，按当前位置读取内容；行索引在后台构建，打开、滚动和搜索不必先把整个文件装进内存。

[![CI](https://github.com/llzx373/ProjectDocs/actions/workflows/ci.yml/badge.svg)](https://github.com/llzx373/ProjectDocs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/llzx373/ProjectDocs?display_name=tag)](https://github.com/llzx373/ProjectDocs/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4)](docs/USER-MANUAL.md#21-系统要求)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green)](#许可)

**[下载最新版](https://github.com/llzx373/ProjectDocs/releases/latest) · [用户手册](docs/USER-MANUAL.md) · [完整功能与限制](docs/FEATURES.md) · [更新记录](CHANGELOG.md)**

![ProjectDocs：工作区文件树与 Markdown 预览](docs/images/fig-25-workspace-preview.png)

## 为什么选择 ProjectDocs

- **大文件打开快**：有界位置读取 + 片段树；首屏只读需要的内容，后台索引可随时取消。
- **原生、轻量**：Win32 + GDI，无 Electron；主程序是单个 `editor.exe`，不需要 .NET 或 VC++ 运行库。
- **适合阅读项目**：多根工作区、文件树、快速打开、项目搜索、代码大纲和最近文件。
- **不只是查看器**：多标签、多光标、分屏、撤销重做、自动缩进、查找替换与安全保存。
- **Markdown 好用**：语法高亮、大纲、折叠、图片、WebView2 预览；没有 WebView2 时回退自绘预览。
- **命令行友好**：`pdc .` 打开当前目录，支持 `文件:行:列`、`--wait`、`--json`、`--diff` 和选区管道。

## 下载与安装

需要 **Windows 10 1809+ 或 Windows 11（x64）**。

| 发行包 | 适合场景 | 使用方法 |
|---|---|---|
| `ProjectDocs-0.1.5-win64-Setup.zip` | 日常使用 | 解压后运行 `install.cmd`；无需管理员权限 |
| `ProjectDocs-0.1.5-win64.zip` | 便携使用 | 解压后运行 `editor.exe`；不写注册表 |
| `SHA256SUMS.txt` | 校验下载 | 核对两个 ZIP 的 SHA-256 |

安装版提供桌面/开始菜单快捷方式、文件关联、目录右键入口和当前用户 PATH。覆盖安装会保留设置、会话与日志。

```bat
pdc .                         打开当前目录
pdc "D:\work space"           打开带空格的目录
pdc README.md                 打开文件
pdc --wait .                  等待窗口关闭后返回
```

安装后请**新开一个终端**。也可以继续使用等价的 `editor .`。

> 工作区默认采用安全只读模式。确需修改时，在「文件 → 允许编辑」中解锁，或启动时加 `--edit`。

## 优点之外，也要知道这些限制

- **不是完整 IDE**：没有 LSP、调试器或扩展市场；代码符号来自轻量解析，不等同于编译器理解。
- **正则是 RE2 子集**：不支持反向引用、环视和 Unicode 属性类。
- **超大文件仍有边界**：真正的落盘模式尚未实现；超过 2 GiB 只标记为“超大文件”。
- **预览有降级差异**：双向滚动同步只在 WebView2 下完整支持；自绘预览是单向同步。
- **主题导入有限**：支持 VS Code `tokenColors` JSON/JSONC，不支持 `tmTheme`；导入主题只临时生效。
- **跨文件替换不是整体事务**：逐文件原子替换并提供失败清单，不能跨文件整体撤销。
- **打印保持简单**：黑白输出，PDF 通过系统“Microsoft Print to PDF”完成。
- **发行包暂无 Authenticode 签名**：Windows 可能显示“未知发布者”；请从本项目 Releases 下载并核对 SHA-256。

完整功能状态、性能实测和所有已知边界见 **[详细功能与技术说明](docs/FEATURES.md)**。

## 常用操作

| 操作 | 快捷键 |
|---|---|
| 快速打开 / 命令面板 | `Ctrl+P` / `Ctrl+Shift+P` |
| 文件树 / 项目搜索 | `Ctrl+B` / `Ctrl+Shift+F` |
| 查找 / 替换 | `Ctrl+F` / `Ctrl+H` |
| Markdown 大纲 / 预览 | `Ctrl+Shift+O` / `Ctrl+Shift+V` |
| 保存 / 另存为 | `Ctrl+S` / `Ctrl+Shift+S` |
| 设置 | `Ctrl+,` |
| 用户手册 | `F1` |

更多鼠标操作、命令行参数、设置和故障排查见 **[用户手册](docs/USER-MANUAL.md)**。

## 从源码构建

需要 Rust 1.80+ 与 PowerShell 7：

```powershell
git clone https://github.com/llzx373/ProjectDocs.git
cd ProjectDocs
cargo build --release --locked
cargo test --workspace --locked
```

构建、基准和贡献流程见 [CONTRIBUTING.md](CONTRIBUTING.md)。需求与架构见 [SPEC.md](SPEC.md)，后续计划见 [ROADMAP.md](ROADMAP.md)。

## 许可

ProjectDocs 按 **MIT OR Apache-2.0** 双许可证发布。详见 [LICENSE-MIT](LICENSE-MIT) 与 [LICENSE-APACHE](LICENSE-APACHE)。
