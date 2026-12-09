# ProjectDocs v0.1.3

文件树从「一只能看和点的只读导航器」变成**能筛、能定位、能建、能改名、能删**的侧栏。
这一版把 `research/FILE-BROWSER-PLAN.md` 的 F1–F6 全部落地。

## 下载

| 文件 | 用途 |
|---|---|
| `ProjectDocs-0.1.3-win64-Setup.zip` | 推荐日常使用；当前用户安装、快捷方式、PATH、文件关联与文件夹右键入口 |
| `ProjectDocs-0.1.3-win64.zip` | 便携版；解压即用，不写注册表 |
| `SHA256SUMS.txt` | 两个 ZIP 的 SHA-256 校验 |

系统要求：**Windows 10 1809+ / Windows 11 x64**。从 0.1.2 升级：解压新的 Setup
ZIP 再运行 `install.cmd` 覆盖安装即可，设置、会话与文件关联保留。

## 本版变更

### 文件树：找得到

- **真的遵守 `.gitignore`**（逐级合并，嵌套仓库不外泄）；
- 顶栏：标题、重读、全部折叠；右缘可拖动改宽度并写回 `sidebar.width`；
- `Ctrl+Alt+R` 在树里定位正在编辑的文件；「当前文件」那一行单独一档底色；
- `/` **过滤已展开的行**（不读一个目录 —— 零 `read_dir`）；
- `tree.sort` / `tree.sort_dirs_first` 排序（立即生效）；
- 行悬停 700 ms 显示绝对路径。

### 文件树：能动手

- 右键菜单（第四个弹出层）八项只读动作：打开 / 纯预览 / 复制路径 / 复制相对路径 /
  在资源管理器中显示 / 作为工作区根添加 / 折叠子树 / 刷新；禁用项都写原因；
- **新建文件 / 新建文件夹**、**重命名**（顶部输入条，名字校验 11 类非法输入，
  大小写改名走两步）；
- **删除**：`Delete` 进回收站、`Shift+Delete` 永久删除，删除前一定先问；
- **`Ctrl+单击` 多选**与批量删除，结果按「成功 N / 失败 M + 原因」回报；
- 删掉一个**正打开着**的文件：标签保留并标「（已删除）」，下一次保存先问另存为。

### 修掉的一个真缺陷

重命名的第一版只改了标签路径，`Ctrl+S` 仍会写回旧名字（保存目标没跟着改）。现在
`Document` 会一起换路径，同时**保留未保存的编辑与撤销栈**（改名没有改变任何字节）。

### 明确不做（理由见 `research/FILE-BROWSER-F6-DECISION.md`）

拖放移动 / 复制、批量重命名、文件类型图标。前两项需要先有一份「文件操作事务」设计
（同名覆盖、跨卷、中途取消、打开着的标签、监听事件配对，任何一条答错都是数据破坏）。

## 验收状态

- `cargo test --workspace --locked`：**全绿**（shell 1947 条，3 条重型测试默认忽略）；
- `cargo test -p projectdocs-conformance --locked`：**32 条全绿**；
- 文档同步：CHANGELOG / README / USER-MANUAL / SPEC / ROADMAP，每个切片一条记录。

## 已知边界

与 0.1.2 相同（RE2 子集正则、轻量符号树、跨文件替换逐文件原子、黑白打印、无
Authenticode 签名等）。完整清单以用户手册与 README 为准。

## 校验

```powershell
Get-FileHash .\ProjectDocs-0.1.3-win64.zip -Algorithm SHA256
Get-FileHash .\ProjectDocs-0.1.3-win64-Setup.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```
