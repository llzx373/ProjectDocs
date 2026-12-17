# ProjectDocs v0.1.9

这一版修复文件末尾按 `Enter` 不新增行的编辑问题：现在在文件尾连续回车，每次都会
新增一行，光标与视口一起跟随到新的空行。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.9-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、`pdc` 命令、PATH、文件关联 |
| `ProjectDocs-0.1.9-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

从旧版升级：解压新的 Setup ZIP，运行 `install.cmd` 覆盖安装。设置、会话、日志与已有
用户文件保留。

## 修了什么

### 文件末尾连续回车现在每次都新增一行

**现象**：光标停在文件末尾时，连续按回车从第二次起不再出现新行；如果文件本来
就以换行结尾，第一次按回车也没有任何反应。

**根因**：文件以 EOL 结尾时，文件长度处是一条只属于编辑面的**虚拟空行**。
`line_of_offset(len)` 会把文件尾报成这一行的行号，但核心层按读文件口径计算的
`offset_of_line(total_lines)` 返回 `None`，因为最后一条行尾之后没有真实字节。
`Editor::newline` 当时创建的 `DocSource` 不知道虚拟尾行，`line_start(line)` 得到
`None` 后直接跳过这个光标；没有生成任何编辑，最终返回 `Unchanged`。因此无尾换行
的文件第一次回车会把 EOL 补上，但从下一次开始失效；已经有尾换行的文件则第一次
就失效。

**修法**：

- `Editor::newline` 在有光标位于文档尾且最后一个字节是 EOL 时，先向
  `line_of_offset(len)` 取得虚拟尾行行号，再用 `DocSource::with_tail` 查询该行。
  虚拟尾行是空行，不复制上一行缩进；按本文档的 EOL（LF / CRLF / CR）插入换行，
  并把光标更新到新的文件尾。
- `DocSource::line_of` 对这次已取得的尾行号直接复用，避免同一个文件尾重复扫描。
- 新增两条回归用例：编辑器层连续回车、撤销与 CRLF；窗口层验证文档增长、光标位于
  新文件尾、视口确实排到新的空行并且光标仍可见。

## 验收

- `cargo test --workspace --locked`：全工作区测试通过（含新增回归用例）。
- `cargo build --release --locked --bin editor`：发布构建成功。
- `installer\test-install.ps1`：安装、`pdc`、覆盖升级、选择性卸载的沙箱验收通过。
- 真实窗口对照（隔离用户数据目录）：输入 `head`，连续投递四次真实
  `WM_KEYDOWN/WM_KEYUP` 的 `Enter`，再输入 `X`，关窗后选择保存退出。
  - 安装版 0.1.8 落盘 `head\nX`（6 字节，只有第一次回车生效）；
  - 修复版落盘 `head\n\n\n\nX`（9 字节，四次回车全部生效）。
- 覆盖安装后用同一脚本复测安装目录中的 0.1.9 可执行文件，落盘 9 字节并正常退出。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.9-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
