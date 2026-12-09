# 贡献指南

感谢你改进 ProjectDocs。请保持项目的核心约束：打开成本不与文件大小线性相关，长操作可取消，功能与文档如实对应。

## 环境

- Windows 10 1809+ 或 Windows 11 x64；
- Rust stable 1.80+，目标 `x86_64-pc-windows-msvc`；
- PowerShell 7（`pwsh`）用于构建、安装和发行脚本；
- WebView2 仅影响预览，不是构建或大部分测试的前置条件。

## 常用命令

```powershell
cargo build --release --locked
cargo test --workspace --locked
.\run.ps1 -Verify
pwsh -NoProfile -File installer\test-install.ps1
```

`run.ps1 -Verify` 还会运行依赖 `benchdata/s8m.bin` 与 `benchdata/s1g.bin` 的性能硬断言。缺少测试数据时脚本会生成它们；这些大文件不要提交。

## 按需脚本（不要跟日常验证一起跑）

有些脚本会**抢前台、移动真实鼠标或接管窗口**，跟着日常命令跑就是干扰正在用电脑的人。
它们只在对应问题被报告时才跑：

| 脚本 | 什么时候跑 | 怎么跑 |
|---|---|---|
| `docs/verify-cursors.ps1` | 用户报告光标 / 命中相关的现象，或改动了 `app::cursor_is_ibeam` / `overlay_hides_text` / 面板几何 | `pwsh -NoProfile -File docs\verify-cursors.ps1 -OnRequest`（不加 `-OnRequest` 时脚本只打印提示并以 0 退出，什么都不碰） |

`cargo test --workspace` 与 `run.ps1 -Verify` **不包含**上面任何一条；日常验证以它们为准。

## 修改约定

- 小步修改，匹配所在模块的命名与结构，不为风格做无关重排。
- 不降低性能预算、不删除边界提示来让测试变绿。
- 新能力必须有实际接线；不要把计划或探针写成已经交付。
- 修改行为时同步更新 `CHANGELOG.md`、`docs/USER-MANUAL.md` 以及受影响的 `README.md`、`docs/FEATURES.md`、`SPEC.md`、`ROADMAP.md`。
- `crates/conformance` 会核对部分文档声明与代码事实；不要绕过这些断言。
- 截图必须来自真实运行窗口。重拍关键界面：
  ```powershell
  cargo build --release --bin editor
  pwsh -NoProfile -File docs\capture-screenshots.ps1
  ```

## 提交与 Pull Request

1. 从最新 `main` 创建主题分支。
2. 确保工作区只包含本次改动，运行上述测试。
3. 在 PR 中说明用户可见变化、验证命令和结果；界面变化附前后截图。
4. 发布由维护者按 [docs/RELEASE.md](docs/RELEASE.md) 执行，普通功能 PR 不自行打版本标签。

提交即表示你同意按项目的 **MIT OR Apache-2.0** 双许可证提供该贡献。
