# 阶段六批次 3 成果 —— 菜单栏（FR-8.4 / 8.7）

> **一句话结论**：`--chrome=modern` 现在有一条真的菜单栏：六张顶级菜单、鼠标与
> 键盘两条路径、弹出层最后画在正文之上；`Alt` / `F10` / `Alt+<助记>` 都能打开，
> `Esc` 两级退出。菜单项点击与快捷键走**同一条** `ScrollOp` 动作路径，并由一条
> 覆盖全部 28 个登记键位的交叉断言守着。
>
> 本批次也顺手修掉了三条**既有缺陷**（`WM_SYSKEYDOWN` 从未被处理 / 侧栏与预览从
> `y=0` 盖住 chrome / `F3` 的 `in_search_only` 标错）与两条**本批次引入后被抓出**
> 的缺陷（弹出层宽度没乘 DPI / hover 把键盘切过去的菜单弹回去）。每条都有造红
> 或真窗口取证。

## 1. 交付形状

| 文件 | 性质 | 内容 |
|---|---|---|
| `crates/shell/src/commands.rs` | 新 | 37 条命令的元数据表、`CommandContext`、可用 / 勾选判据、`Command::ops()`、`MENU_LESS_KEYS` |
| `crates/shell/src/menu.rs` | 新 | 六张菜单的定义、菜单栏 / 弹出层布局、命中、`Focus` 状态机、`MenuKey` 翻译 |
| `crates/shell/src/app.rs` | 改 | `command_context()`、`menu_click()`、菜单 hover、`WM_SYSKEYDOWN` / `WM_SYSCHAR` / `WM_ACTIVATE`、`ScrollOp::MenuBar` / `MenuOpen` / `RunCommand`、面板 `top_offset` |
| `crates/shell/src/view.rs` | 改 | `MenuBarStrip` / `PopupStrip`、`draw_menu_bar` / `draw_popup`、弹出层最后画 |
| `crates/shell/src/dirty.rs` | 改 | 三个布尔扩到六个（标题 / 菜单 / 工具栏 / 正文 / 状态栏 / 整窗），`rects()` 纯函数 |
| `crates/shell/src/theme.rs` | 改 | 8 个 chrome / 菜单颜色字段，5 套主题各一份 |
| `filetree` / `results` / `outline` / `preview` / `quickopen` | 改 | 新增 `layout_in(..., top_offset)`；classic 传 0，与之前逐字节相同 |

## 2. 六张菜单

| 菜单 | 助记 | 项数（含分隔线） |
|---|---|---|
| 文件(F) | `Alt+F` | 7（保存 / 另存为 / 重新载入 / ─ / 关闭标签 / ─ / 退出） |
| 编辑(E) | `Alt+E` | 11（撤销 / 重做 / ─ / 剪切 / 复制 / 粘贴 / ─ / 全选 / ─ / 查找 / 替换） |
| 选择(S) | `Alt+S` | 7（加下一处 / 跳过一处 / 选中所有出现 / ─ / 向上加光标 / 向下加光标 / 收起额外光标） |
| 搜索(N) | `Alt+N` | 12（查找 / 替换 / ─ / 下一处 / 上一处 / ─ / 仅在选区 / 正则 / 大小写 / 全词 / ─ / 在项目中搜索） |
| 查看(V) | `Alt+V` | 7（文件树 / 大纲 / 预览 / ─ / 自动换行 / ─ / 循环主题） |
| 转到(G) | `Alt+G` | 8（跳转到行 / 快速打开 / ─ / 下一个标签 / 上一个标签 / ─ / 文档首 / 文档末） |

**明确不做**（与 PLAN §4.4 一致）：子菜单、可滚动菜单、「帮助」菜单（仓库里没有
用户文档可链）、「打开…」菜单项（不在本阶段命令表里）。`Quit` 的 `Alt+F4` 只作为
**文字**显示，真实路径是 `WM_SYSKEYDOWN` → `DefWindowProcW` → `WM_CLOSE`，不经过
`key_ops`，所以它的 `key` 是 `None`，不参加交叉断言。

## 3. 交互矩阵

| 事件 | 行为 |
|---|---|
| 单击顶级项（正文模式） | `Document → Popup(i)`，冻结 `CommandContext` |
| 单击另一个顶级项（弹出层开着） | 切到那一个；冻结的上下文**不变** |
| 再点同一个顶级项 | 收起全部 |
| 单击可用项 | 收起菜单 + 执行命令 |
| 单击分隔线 / 禁用项 / 描边 | 吞掉，不执行、不关菜单 |
| 单击弹出层外 | 收起全部，**吞掉这次点击**（不落到正文 / 标签） |
| `Alt` 单独按一下 / `F10` | 菜单栏获得焦点；再按一次收起 |
| `Alt+<助记>` | 直接展开对应菜单 |
| `MenuBar` 里 `←/→` | 在六张菜单间循环 |
| `MenuBar` 里 `↓/Enter` | 展开当前菜单，高亮第一个可用项 |
| `Popup` 里 `↑/↓` | 跳过分隔线与禁用项、两端环绕 |
| `Popup` 里 `←/→` | 切上一张 / 下一张菜单，高亮各自的第一个可用项 |
| `Popup` 里 `Enter` | 执行高亮项（禁用项不执行，菜单保持） |
| `Popup` 里 `Esc` | 回菜单栏（一级退出） |
| `MenuBar` 里 `Esc` / `F10` | 关掉菜单层（二级退出） |
| `Alt+F4` / `Alt+Space` / `Alt+Tab` | 先关菜单，再原样交回 `DefWindowProcW` |
| `Ctrl+Shift+F/O/V` | 先关菜单，再交给 `key_ops`（结果列表 / 大纲 / 预览） |
| 菜单开着时打字 | `WM_KEYDOWN` 与 `WM_CHAR` 都被吞掉，**不进正文**（真窗口实测 907 字节不变） |
| 窗口失活 | 收起菜单、清 hover |

## 4. 冻结上下文（FR-8.4.6）

菜单打开那一刻调一次 `command_context()` 并写进 `MenuState::freeze`；打开期间
撤销深度、选区、搜索开关都不再读。于是「菜单项在光标下变灰 / 变亮」不可能发生。
唯一的例外是**冻结之后创建一个新菜单**：`Popup → Popup` 切换仍用同一份冻结值
（`menu_key_event` / `note_chrome_hover` 都不重算）。

## 5. 脏区

`DirtyRegion` 从 3 个布尔扩到 6 个：

| 变化 | 脏区 |
|---|---|
| 窗口控件 hover | `title_only()` —— **不再借 `body_only` 重画正文** |
| 菜单栏 hover / 选中项移动 | `menu_only()` |
| 弹出层打开 / 关闭 / 换菜单 / 行高亮 | `menu_and_body()`（弹出层盖在正文上，旧位置要盖回去） |
| 失焦 | 上面两者按需合并 |

`DirtyRegion::rects()` 是纯函数，`invalidate()` 只按它返回的矩形 `InvalidateRect`。
`whole()` 仍然返回 1 个整窗矩形。

## 6. 真窗口取证

窗口 1024×640、DPI 192（`--chrome=modern`），`--chrome-probe` 输出：

```text
title_h=60  menu_h=48  toolbar_h=0  chrome_h=108
body = { top: 108, h: 464, rows: 11 }  ok=true
```

| 截图 | 验证什么 |
|---|---|
| [menu-file-open.png](data/shots/menu-file-open.png) | 文件菜单：保存 / 另存为 / 重新载入 / 关闭标签（灰） / 退出；弹出层宽度容得下 `Ctrl+Shift+S` |
| [menu-hover-switch.png](data/shots/menu-hover-switch.png) | 文件菜单开着时把指针移到「编辑(E)」：弹出层**直接切过去**（FR-8.4.3），高亮落在粘贴 |
| [menu-edit-keyboard.png](data/shots/menu-edit-keyboard.png) | `F10` → `↓` 打开文件菜单 → `→` 切到编辑菜单；高亮落在**第一个可用项**（粘贴），撤销 / 重做 / 剪切 / 复制都灰着 |
| [menu-typing-swallowed.png](data/shots/menu-typing-swallowed.png) | 菜单开着时敲 `x` 再 `Esc` 两次：状态栏仍是 **907 字节**、没有脏标记 |

复跑：

```powershell
cargo build --release -p projectdocs-shell
.\target\release\editor.exe --chrome=modern sample\hello.md
.\target\release\editor.exe --chrome-probe --chrome=modern --client 1024x640 --scale 2.0 --tabs 3
```

## 7. 本批次抓出并修掉的缺陷

| # | 缺陷 | 怎么发现 | 根因 / 修法 |
|---|---|---|---|
| 1 | 弹出层只有 `POPUP_MIN_W` 宽，`Ctrl+Shift+S` 溢出到正文上 | 真窗口截图 | `popup_layout` 的文本宽度是**逻辑像素**，没乘 `scale`。修：`scale_px(text_w(...))` |
| 2 | 键盘 `→` 切到编辑菜单后，任何一条与指针无关的 `WM_MOUSEMOVE` 把菜单弹回文件 | 真窗口键盘序列 | hover 判据写成了「hover 项 ≠ 当前菜单」而不是「hover **变化**」。修：只在 `hover_bar` 变化时切 |
| 3 | `F3` / `Shift+F3` 标成 `in_search_only = false`，交叉断言红 | 新增交叉断言 | 数据错误。修：两项改 `true`（`key_ops` 只在搜索条开着时产出它们） |
| 4 | 菜单开着按 `Alt+F4` 被吞掉（`PassSystem` 分支返回了 `LRESULT(0)`） | 代码审查 | 修：`PassSystem` 调 `DefWindowProcW` |
| 5 | 侧栏 / 预览 / 快速打开仍然从 `y=0` 起，会盖住标题行与菜单栏 | 读 PLAN §4.3 第一条 | 五个 `layout` 增加 `layout_in(..., top_offset)`；app 传 `ChromeRects::body.top`（classic 传 0） |
| 6 | 真实窗口上 `Alt+Z`（软换行）/ `Shift+Alt+1/0` 一直没生效 | 接 `WM_SYSKEYDOWN` 时发现 | 旧代码只接 `WM_KEYDOWN`，而按住 `Alt` 时 Windows 发的是 `WM_SYSKEYDOWN`。本批次新增该分支，把同一批键位交给既有 `handle_key` |
| 7 | 光标画在 chrome 里（modern 下画进菜单栏，classic 下画进标签栏） | 写菜单栏像素测试时核对坐标 | `caret_rect` 的坐标口径是**相对正文区左上角**，但绘制层直接当客户区坐标用。修：绘制主 / 额外光标时补 `body.top`；并新增 `caret_rect_is_shifted_below_the_chrome` 像素测试 |
| 8 | `chrome_h` 只在 `draw_title` 的帧里被赋值，打字触发的 body-only 帧会让 IME 候选框跳到正文顶上 | 核对脏区拆分对 `FrameStats` 的影响 | `chrome_h` 是**几何**，不是「这一帧画了没有」。修：只要 `frame.chrome` 存在就写 `stats.chrome_h` |
| 9 | 菜单开着按 `Alt+F4`：窗口没关，反而弹出「选择」菜单 | 真窗口键盘序列 | `VK_F4 = 0x73`，而 `char::from_u32(0x73) == 's'` —— 助记键路径把 F4 当成 `Alt+S`。修：新增 `menu::mnemonic_for_vk`，只认 `0x41..=0x5A`（大写字母 VK 段）；并加单测钉住「F4 不是 S」 |

## 8. 测试

- `menu::tests`：16 条（六菜单助记唯一 / 每项都在命令表 / 六个等宽项不重叠 /
  命中唯一 / 冻结 / `first_enabled` 跳过禁用与分隔并环绕 / 弹出层不越界且底部上翻 /
  行矩形半开 / `Esc` 两级 / 方向键与 `Enter` / 吞字符与放行四个特例 / 菜单栏箭头环绕）。
- `commands::tests`：8 条（表长度 / 标签非空 / `meta` 全覆盖 / 加速键文字与键位一致 /
  禁用判据 / 勾选判据 / `ops()` 非空 / 搜索专属项）。
- `view::chrome_pixel_tests`：新增 2 条（菜单栏六项文字 + 活动 / hover 底色；
  弹出层底色 / 分隔线 / 勾选列 / 禁用项文字）。
- `app::tests`：新增 2 条交叉断言（28 个登记键位 → `key_ops` 首个动作 ==
  `Command::ops()` 首个动作；`MENU_LESS_KEYS` 真的不在表里）。

全量结果：`cargo test --release -p projectdocs-shell` **876 passed / 0 failed / 1 ignored**
（基线 837，本批次 +39）；`cargo test --workspace` 1705 passed / 0 failed。
