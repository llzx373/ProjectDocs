# 文件浏览器（文件树侧栏）补全计划

> **这是计划，不是成果。** 本文里带 ✅ 的才是代码里已经存在、有断言守着的事实；
> 其余全部是**待做**。任何一片在做完之前，README / 用户手册 / CHANGELOG 都不许写成
> 「已实现」——那正是 0.1.2 里「落盘模式」被摘掉的原因。
>
> 现状基线取自 v0.1.2（2026-12-08，提交 `0c098e5` + 发布提交）的真实代码与真实窗口。

---

## 0. 一句话

现在的文件树是一个**只读的懒加载导航器**：能看、能展开、能点开文件，除此之外什么都做不了。
补全它要分三段走，**顺序不能乱**：先把三处「文档说有、代码没有」的口径补齐（名实对齐），
再补导航体验（顶栏、过滤、定位、滚动条、宽度拖动），最后才动**写盘类**操作
（新建 / 重命名 / 删除）。前两段只碰读路径，风险低、感知强；第三段会把产品从
「阅读器」推向「文件管理器」，必须单独拍板。

---

## 1. 定位、不变量与不做的事

### 1.1 定位

README 第 107 行定下的产品收敛仍然有效：**目标是「快速打开 AI 工作区、阅读文档和代码」，
不是继续扩张编辑功能**。文件树的补全因此按「读 → 找 → 写」的价值排序，
而不是按「别的编辑器有什么」排序。

### 1.2 不能退让的不变量（每一片都必须守住）

| # | 不变量 | 现状证据 | 补全时怎么守 |
|---|---|---|---|
| 1 | **启动读目录 0 次**（SPEC §4.1 铁律 2） | `Tree::new` / `with_roots` 一次 IO 都不做；`filetree::fs_reads()` 计数器 + `opening_a_tree_reads_no_directory` | 新增的顶栏 / 过滤 / 排序 / 定位**都不许**在打开侧边栏时读盘 |
| 2 | **一次展开 = 一次 `read_dir`** | `read_layer` 是唯一读点；`expanding_a_directory_reads_exactly_one_directory` 数增量必须为 1 | 任何新增的读（`.gitignore` 内容、目录 stat）都必须**单独计数、单独断言**，不许混进 `fs_reads` |
| 3 | **零第三方依赖** | `filetree.rs` / `view.rs` 不引任何 crate | 文件操作只用 `windows` crate 已有的绑定 |
| 4 | **自绘 UI，零新窗口类** | 菜单 / 标签 / 侧栏全是 `FillRect` + `DrawTextW` | 右键菜单、内联重命名、确认框都走自绘弹出层 |
| 5 | **用户点的是他眼睛看到的那个矩形** | 命中一律读**上一帧真的画出去**的几何（`tree_last_layout` / `popup_last_layout`） | 新增的行内控件（箭头、按钮、输入框）沿用这条纪律 |
| 6 | **设置项一律接线** | `settings_page` 有一条断言：可改行数 == `settings_schema::SPECS` 键数 | 新增设置项必须同时进 schema、进页面、进手册，且真的被读 |

### 1.3 明确不做（写在这里，免得每片都重新争一遍）

| 不做 | 理由 |
|---|---|
| 树里跑 Git（装饰 / 暂存 / 提交） | ROADMAP §5 已把 Git GUI 列为不做；只读装饰看着便宜，但它是「先要一份 git 索引、再要刷新时机」的入口 |
| 终端 / 在树里跑命令 | 同上 |
| 树内全文 / 符号索引 | 那是「项目搜索」和「快速打开」的职责，树只做**已加载行**的导航 |
| 拖放移动 / 复制文件（F6） | 移动语义、跨卷、冲突、多选、失败清单全都要先有；见 §4.6 |
| 多选批量操作（F6） | 同上；先有单选的重命名 / 删除，再谈批量 |
| 虚拟机式「目录大小」 | 要递归 stat，直接违反不变量 1 的精神 |

---

## 2. 现状基线（代码事实，不是印象）

### 2.1 已经交付、不能回退的

| 能力 | 落在哪 | 守着它的断言 / 证据 |
|---|---|---|
| 懒加载树（只有展开过的目录才有孩子） | `crates/shell/src/filetree.rs` | `opening_a_tree_reads_no_directory`、`expanding_a_directory_reads_exactly_one_directory`、`a_collapsed_directory_keeps_its_children_so_re_expanding_is_free` |
| 目录优先 + 不区分大小写 + 原名兜底的稳定排序 | `filetree::sort_entries` | `directories_come_first_then_names_case_insensitively`、`equal_names_in_different_case_have_a_deterministic_order` |
| 多根（≤ 16，重复/嵌套被拒） | `crates/shell/src/workspace.rs` + `Tree::with_roots` | `two_roots_are_independent_rows_and_expansions`、`opening_two_roots_reads_exactly_two_directories` |
| 每根一个递归监听，事件只刷新受影响那个根 | `crates/shell/src/tree_watch.rs` + `app::sync_tree_watch` | `tree_watch_overflow_forces_a_refresh_with_a_visible_status` |
| 隐藏文件过滤（点开头） | `filetree::read_layer` + `sidebar.show_hidden` | 设置页 live arm 会重建树 |
| 面板宽度（120–600）与窄窗夹半 | `filetree::panel_width_for` | `the_setting_is_clamped_and_the_window_still_wins`、`panel_width_never_eats_the_editor_on_a_narrow_window` |
| 键盘 `↑↓` / `←→` / `Enter` / `Esc` | `app::key_ops`（`NavigationFocus::Tree` 分支） | `tree_keyboard_can_expand_select_open_and_return_to_the_document` |
| 选中行底色 / 焦点竖条 / 错误行红字 | `view::draw_tree_panel` + `TreePanel` | 像素断言 `custom_ui_pixels_are_drawn_into_a_dib_and_asserted` 一族 |
| 点击 / 滚轮 / DPI 缩放 / 命中 | `filetree::layout_in` / `hit_test` | `clicking_a_row_hits_that_row`、`layout_scales_with_dpi`、`scrolling_the_panel_reports_indices_in_the_full_row_space` |
| 树里的 `Shift+单击` 直进纯预览页（G3） | `app::tree_click_with` | `tree_double_click_toggles_once` 一族 |

### 2.2 代码里**没有**的（这就是要补的东西）

| 缺什么 | 证据（代码里搜不到的东西） |
|---|---|
| **`.gitignore` 判据** | `filetree::read_layer` 只过滤 `name.starts_with('.')`；`traverse::respect_gitignore()` 的消费者是 `quickopen` / `results` / `findall` / `ws_replace`，**没有 `filetree`** |
| **顶栏内容** | `refresh_tree` 把 `header_h` 传进 `panel_rows` / `layout_in`（预留了一行），但 `draw_tree_panel` 不画标题，`TreePanel` 也没有 `title` 字段；`TreeHit` 没有 `Header` 变体（点顶栏落到 `Gap`，被吞掉） |
| **右键菜单** | `menu.rs` 有三个弹出层哨兵（`TAB_CONTEXT_MENU` / `TAB_LIST_MENU` / `BODY_CONTEXT_MENU`），没有树的；`app` 里 `WM_RBUTTONDOWN` 对侧栏不做任何事 |
| **任何文件写操作** | 全仓搜不到 `CreateFileW` / `CreateDirectoryW` / `MoveFileExW` 用于「新建 / 重命名」的调用，也没有回收站删除（`SHFileOperation` / `IFileOperation`） |
| **内联重命名 / 输入框** | 侧栏里没有任何「行内编辑」状态；输入条是**顶部通道**的（`Frame::prompt`），不在侧栏里 |
| **过滤框 / 排序选项** | `rows()` 只有一种顺序；无过滤参数、无设置项 |
| **树自己的滚动条** | ROADMAP §4.8 明写：「文件树 / 大纲 / 结果列表 / 预览没有自己的滚动条（只有滚轮）」 |
| **拖动侧栏右缘改宽度** | 只有 `DividerDrag`（分屏）与 `PreviewDividerDrag`（预览）；侧栏宽度只能改设置 |
| **当前文件标记 / 在树中定位** | `TreePanel` 只有 `selected`（树自己的选择）；没有「活动标签的路径」这条线 |
| **tooltip / 图标** | 标签有 tooltip；树行没有。行只有 `▸ ▾` 两个字符 |

### 2.3 选中是个**行号**，不是身份

`WindowRun::tree_selected: Option<usize>`（`app.rs`）在 20 多处被读写，
`refresh_tree` 里还要「存档 → 重读 → 按路径找回来」兜一次底
（`refresh_tree_roots` 里的 `selected_path` / `restored`）。

这在**只读导航**下够用；一旦有过滤、排序、右键菜单、重命名、删除，它就是错的源头：
任何一次行序变化（过滤命中变少、目录被折叠、外部删了一个兄弟项）都会让「选中的行」
指向另一项。**F2 的第一件事就是把它换成路径键。**

---

## 3. 先修：四处「名不副实」（D0 系列）

> 这四条的共同点：**代码没做，但文档 / 界面 / 注释里有另一种说法**。照 ROADMAP §7.2
> 最后一条（「用『未接线』的设置项假装功能已经存在」不可接受），它们比新功能优先。

### D1 `.gitignore`：设置页和手册都说树遵守，代码不遵守

**现状**：`tree.respect_gitignore` 的说明写着「文件树 / 项目搜索遵守 `.gitignore`（逐级合并）；
关掉后连被忽略的文件也能看到」；用户手册 §4.3 也写「文件树与项目搜索共用同一份判据」。
但树读目录走 `RealFs::read_dir` + `read_layer`，两者都不看 `.gitignore`。

**实证（2026-12-08，v0.1.2 的 `target\release\editor.exe`）**：

```powershell
$probe = '.pdc-tmp\tree-gitignore-probe'
New-Item -ItemType Directory -Force (Join-Path $probe 'ignored') | Out-Null
Set-Content (Join-Path $probe '.gitignore') 'ignored/' -Encoding utf8 -NoNewline
Set-Content (Join-Path $probe 'ignored\secret.txt') 'secret' -Encoding utf8 -NoNewline
Set-Content (Join-Path $probe 'visible.txt') 'visible' -Encoding utf8 -NoNewline
$env:PDC_DEBUG_TREE='1'
Start-Process .\target\release\editor.exe -ArgumentList @('--open-sidebar', $probe) `
  -RedirectStandardError .pdc-tmp\probe.err
# 实测：tree: rows_drawn=3 —— root + ignored + visible.txt
```

三行对应「根 + `ignored/` + `visible.txt`」，说明**被 `.gitignore` 排除的目录照样列出来**；
`.gitignore` 自己没出现（点开头 → 隐藏过滤是生效的），所以两个判据里只有一个是活的。

**修法（F1-1）**：

1. 在 `read_layer` 之后加一层 `.gitignore` 判据：条目先算**相对所属根**的路径，
   再与「从根到该目录逐级合并的规则」比对；
2. 规则来源：`read_dir` 的结果里**本来就包含** `.gitignore`（只是被隐藏过滤掉了），
   所以「这一层有没有 `.gitignore`」**零额外 IO**；只有存在时才读它的内容，
   读到的 `Gitignore`（`crates/shell/src/gitignore.rs` 已有解析器）**缓存进 `Node`**，
   子目录从父节点继承再叠加自己那一层；
3. 计数器口径：`fs_reads` 仍然只数 `read_dir`；另加 `cfg_reads()` 数「读了几个 `.gitignore`」，
   两条断言分开写（`expanding_a_directory_reads_exactly_one_directory` 不许被改弱）；
4. 关掉设置（`tree.respect_gitignore=false`）时判据整体短路 —— 与 `sidebar.show_hidden` 同一条
   「改完立即生效 = 丢掉重建」的路。

**能造红的断言**：

| 断言 | 在旧代码上为什么红 |
|---|---|
| `ignored_entries_are_hidden_by_the_root_gitignore` | 旧代码没有判据，`ignored/` 一定在 rows 里 |
| `nested_gitignore_adds_rules_without_rereading_ancestors` | 旧代码不读任何 `.gitignore`；同时钉住「不重复读祖先」 |
| `gitignore_off_lists_everything_again` | 旧代码永远列出全部（写死的行为）→ 这条一开始是绿的，必须先让它跟着开关才能变红 |
| `hidden_dot_entries_stay_filtered_regardless_of_gitignore` | 防止新判据顺手把隐藏文件开关改坏 |

**文档同步**：手册 §4.3 那一行改成**准确说法**（「遵守 `.gitignore`；逐级合并；被忽略的目录在
树里也不出现」→ 做完才写），设置页说明保持，README 的 `tree.respect_gitignore` 行补一句
「树与项目搜索共用同一份判据、同一条开关」。

> **如果决定不做**，那就反过来：把设置项从「文件树 / 项目搜索」改成「项目搜索」，
> 手册那一行删掉树的承诺。**两种做法都可以，唯独不许维持现在的状态。**

### D2 顶栏：预留了一行，什么都没画

`refresh_tree` 里 `header_h = view::scaled_line_height(scale)` 被算出来、传给
`panel_rows(...)` 和 `layout_in(...)`，于是侧栏顶部空出一条 20 dp 的带；
`draw_tree_panel` 只画「底色 + 右边 1 px 分隔线 + 行」，**标题条一个字都没有**。
`filetree.rs` 模块文档里的 ASCII 草图却画着 `│ 文件树 · F:\srcs\... │` —— 图比代码诚实。

顺带两个后果：这一条带上的点击落到 `TreeHit::Gap`（被吞掉，什么也不发生）；
像素断言也从来没有断言过它。

**修法（F1-2）**：给顶栏内容，而不是删掉预留（预留让树的第 0 行与右侧标签栏同高，
视觉上是对的）：左边一行标题（单根 = 根名，多根 = `N 个根 · 主根名`），
右边两个 16 dp 的命中格 `⟳`（重读已加载层）与 `⊟`（全部折叠）。
`TreeHit` 增加 `Header(HeaderKind)`；`hit_test` 的 `Gap` 分支要先问顶栏。

### D3 键盘：树里只有四个方向键

`NavigationFocus::Tree` 分支只认 `↑↓←→ Enter Esc`。`Home` / `End` / `PgUp` / `PgDn`
掉到正文分支去了（正文里它们当然是行首/行尾/翻页 —— 但**焦点在树里时**不该动正文）。
结果列表与 Find All 早就补了 `PgUp` / `PgDn`，树反而没有。

**能造红的断言**：`home_and_end_in_the_tree_select_the_first_and_last_row`、
`page_keys_move_by_one_screen_and_never_touch_the_caret`（同时断言正文光标没动）。

### D4 选中 = 行号

见 §2.3。**修法**：`tree_selected: Option<PathBuf>`（外加 `tree_selected_row: Cell<Option<usize>>`
缓存本帧解析结果），`refresh_tree` 时用 `Tree::row_of_path` 解析；找不到就退到邻近行并
在状态栏说明。这条改动是 F2 过滤 / F3 右键 / F4 重命名的**前置条件**，
单独一片做、单独一片测。

---

## 4. 切片

> 成本口径沿用 ROADMAP：S（< 1 周）、M（1–3 周）、L（> 3 周），不含文档 / 验收 / 复查。
> 每片的「验收」都要求**至少一条在旧代码上会红**的断言（ROADMAP §7.1 第 1 条）。

### 4.1 F1：名实对齐 + 顶栏 + 键盘 + 当前文件（P0，S–M）

**目标**：让树「说的话」与「做的事」一致，并补上导航最基本的几样：顶栏、完整键盘、
「我现在看的这个文件在树的哪儿」。

**交付**

| 编号 | 内容 |
|---|---|
| F1-1 | `.gitignore` 判据落地（D1），开关立即生效，两个计数器分开 |
| F1-2 | 顶栏：标题 + `⟳` 重读 + `⊟` 全部折叠（D2） |
| F1-3 | 键盘补全：`Home` / `End` / `PgUp` / `PgDn`（D3）；`←` 在已折叠目录上跳到父目录 |
| F1-4 | 当前文件：活动标签的路径在树里画**另一种底色**（与「选中」区分），切换标签时跟着变 |
| F1-5 | 在树中定位命令：逐层展开到目标并选中（**有界**：深度 ≤ 64、单层 ≤ 2 万项、总读 ≤ 64 次 `read_dir`），状态栏写「已展开 N 层」 |
| F1-6 | 侧栏右缘可拖动改宽（落盘 `sidebar.width`；与预览分隔条同一套拖动 + 写回 + 「只对本窗口生效」兜底） |

**验收**

- `tree_reveal_expands_only_the_ancestors_of_the_target`：`FakeFs` 计数 = 深度条数；
  目标不存在时不展开任何东西，状态栏说「不在树里（可能被 .gitignore 排除）」；
- `reveal_stops_at_the_depth_cap_and_says_so`：桩目录 100 层时读 64 次就停，且行文字带提示；
- `active_file_row_and_selected_row_are_different_colours`：像素断言（两种底色各一处哨兵）；
- `dragging_the_sidebar_edge_writes_back_and_clamps`：拖动到 0 / 到超大值时分别是 120 / 600，
  写回走 `settings_store::Store::set`；
- 真窗口取证：`PDC_DEBUG_TREE=1` 的 `rows_drawn` 在 `--open-sidebar` 下与「顶栏 + N 行」对得上；
  `docs/verify-filetree.ps1`（新增，见 §9.2）断言面板宽 = 拖动后的值。

**风险 / 边界**

- 定位会读盘（最多 64 次），必须**只读祖先链**，不许顺手把兄弟目录也读了；
- 「当前文件」只对**已保存路径**有意义：无标题文档没有行，此时不画；
- 拖动改宽与 `sidebar.width` 的 `Apply::Live` arm 会互相触发一次重排 —— 要保证不会每条
  `WM_MOUSEMOVE` 都写盘（松手才写，与预览分隔条同一节奏）。

---

### 4.2 F2：过滤、排序、tooltip、稳定身份（P1，M）

**目标**：20 万文件的仓库里，树能回答「我关心的那几个在哪儿」；同时把选中换成路径键，
为写操作铺路。

**交付**

| 编号 | 内容 |
|---|---|
| F2-1 | 选中改路径键（D4）+ `Tree::row_of_path` |
| F2-2 | 过滤框：树顶栏下方一行输入，**只过滤已加载的行**（不读盘、不建索引），命中项保留祖先链；`/` 聚焦、`Esc` 清空并回到树焦点；命中行数 > 500 时截断并标「已过滤 · 显示 500 / N」 |
| F2-3 | 排序选项：`tree.sort`（`name` / `name_desc` / `mtime` / `size`）+ `tree.sort_dirs_first`；只对**已读层**重排，切换立即生效（零 IO） |
| F2-4 | 行 tooltip：悬停 400 ms 显示「所属根 + 相对路径」（复用标签 tooltip 的定时器与绘制） |

**验收**

- `filter_reads_no_directory`：过滤前后 `fs_reads()` 增量必须为 **0**（这是本片最容易破的一条）；
- `filter_keeps_ancestors_so_a_hit_is_reachable`、`filter_caps_rows_and_says_it_truncated`；
- `selection_survives_collapse_and_refilter`：选中 `docs/guide.md` → 折叠父目录 → 重新过滤 → 仍指向同一路径；
- `sort_by_mtime_reorders_loaded_layers_and_reads_nothing`：`FakeFs` 的 mtime 可控；
- `tooltip_shows_root_and_relative_path_for_multi_root`：多根时相对路径以**该行所属根**为基准。

**风险 / 边界**

- 过滤只看已加载行 → 用户可能「过滤了却看不见被折叠的命中」。必须在过滤框右侧明写
  「只搜已展开的目录」；想要全库搜索的人应该用 `Ctrl+Shift+F` / `Ctrl+P`；
- 排序需要 `mtime` / `size` → 现在 `DirReader` 只返回 `(名字, 是否目录)`。**这是一次契约变更**：
  要么扩 trait（`Entry` 加 `mtime` / `len`，`RealFs` 用 `read_dir` 已经拿到的
  `WIN32_FIND_DATA` 免 stat），要么只在 `RealFs` 里旁路取。倾向**扩 trait**，
  并让 `FakeFs` 继续可控 —— 否则「排序不读盘」这条就不可测。

---

### 4.3 F3：右键菜单 + 只读动作族（P1，M）

**目标**：让树从「点开文件」变成「能对一项做点什么」，且第一版**只有只读动作**
（不写盘、不删、不改名）—— 风险为零，先把菜单这一整套基础设施铺好。

**交付**

| 编号 | 内容 |
|---|---|
| F3-1 | `TREE_CONTEXT_MENU` 弹出层（第四个哨兵），按目标分派行：文件 / 目录 / 根 / 空白 |
| F3-2 | 只读动作：打开、在新标签打开、纯预览打开、复制路径、复制相对路径、在资源管理器中显示、作为工作区根添加（目录）、在此文件夹中搜索（目录）、折叠该子树、刷新 |
| F3-3 | 全部动作进 `Command` 枚举 + `CommandMeta`（label / 加速键 / 启用条件 / 勾选态），命令面板同源 |
| F3-4 | `CommandContext` 增加树目标字段（`tree_has_target` / `tree_target_is_dir` / `tree_target_is_root` / `tree_target_is_open_doc`） |

**验收**

- `tree_context_menu_differs_for_file_directory_root_and_gap`（纯逻辑，喂四种目标）；
- `right_click_on_the_tree_never_moves_the_document_caret`：与标签右键同一条纪律
  （右键不改变左键的选择 / 不动光标）；
- `menu_layer_open_makes_the_whole_client_area_arrow` 已有断言覆盖，新增一条：
  树右键菜单开着时侧栏里也是箭头；
- `copy_relative_path_uses_the_owning_root`：多根下同一相对路径的两个文件给出不同结果；
- 像素：`tree_context_menu_draws_its_items_and_disabled_reasons`（禁用项右端写明原因）。

**风险 / 边界**

- 弹出层会盖住侧栏与正文，命中优先级必须写进现有的唯一入口（`menu_click`）——
  那里已经有「浮层 → 结果 → Find All → 大纲 → 侧栏 → 标签栏 → 正文」的顺序，
  树右键菜单属于**浮层层**，排在侧栏之前；
- 「在资源管理器中显示」要选**文件**而不是目录（`explorer.exe /select,`），并且
  对未保存文档禁用；对 UNC 路径要验证 `explorer` 的行为。

---

### 4.4 F4：新建 + 内联重命名（P2，M–L，**需要拍板**）

> 从这一片开始**写盘**。它把产品从「阅读器」推向「文件管理器」，见 §11 决策点 1。

**目标**：不离开应用就能建一个笔记 / 改一个文件名；每一步的失败都说得清。

**交付**

| 编号 | 内容 |
|---|---|
| F4-1 | 新建文件 / 新建文件夹（目录行与根行右键）：默认名 `新建文件.txt` / `新建文件夹`，冲突时追加 ` (2)`；建完**立刻进入内联重命名**并选中 |
| F4-2 | 内联重命名：输入框覆盖在该行上（自绘 + IME，复用 `tsf` / `ime` 的 composition 通道）；`Enter` 提交、`Esc` 取消、点别处提交 |
| F4-3 | 名字校验在**输入时**就做：`\ / : * ? " < > \|`、保留名（`CON` / `NUL` / `COM1`…）、尾随点/空格、与同级重名（不区分大小写）、135 字符上限 |
| F4-4 | 大小写改名走两步（`a.txt` → `A.txt`：先 `a.txt.tmp-rename` 再 `A.txt`） |
| F4-5 | 与打开标签联动：改名后 `Buffer::set_path` 更新标签；目标路径已被另一个打开文档占用 → 拒绝并说明 |
| F4-6 | 写盘失败（只读 / 占用 / 权限 / 路径过长）逐条给原因，状态栏一行 + 行内红字 |

**验收**

- `renaming_an_open_document_updates_the_tab_path_and_save_target`（走真实保存路径再断言）；
- `rename_rejects_illegal_names_before_touching_disk`（`FakeFs` 的写调用计数为 0）；
- `case_only_rename_uses_two_steps_and_ends_with_the_new_name`；
- `new_file_enters_rename_immediately_and_focuses_the_input`；
- `rename_into_an_existing_name_says_which_file_conflicts`；
- 真窗口：IME 下输入中文名（组合期不提交、提交后行名字变）—— 这是唯一必须人眼/脚本
  取证的项，写进 `docs/verify-filetree.ps1`。

**风险 / 边界**

- **内联编辑是自绘 UI 里最容易出错的东西**：composition 窗口位置、`Esc` 与「关侧栏」冲突、
  失焦时提交还是取消、撤销（这一片不做文件系统撤销，见 §10.7）；
- 只读工作区（`reader.default_read_only`）下是否允许改名 —— 见 §11 决策点 6；
- 与监听器打架：自己改名会触发一次 `ReadDirectoryChangesW`，可能出现「刚改完又刷一次」。
  规则：**操作后主动抑制一次事件**，而不是靠刷新兜底。

---

### 4.5 F5：删除（P2，M–L，**需要拍板**）

**交付**

| 编号 | 内容 |
|---|---|
| F5-1 | 删除到**回收站**（`IFileOperation`；COM 在 UI 线程初始化一次），`Shift+Delete` = 永久删除 |
| F5-2 | 确认面板：复用关窗面板的自绘样式，写明目标名、是否目录、是否只读；目录**不预扫**（不递归统计，超过即不显示项数） |
| F5-3 | 删除一个**已打开**的文档：标签标「已删除」，缓冲保留（不静默丢内容），下次保存默认「另存为」 |
| F5-4 | 失败清单：成功 N / 失败 M + 每条原因；无撤销，状态栏明写「可从回收站还原」 |

**验收**：

- `delete_marks_the_open_tab_as_deleted_and_keeps_the_buffer`；
- `delete_uses_the_shell_layer_not_remove_dir_all`（薄层替身计数）；
- `delete_reports_each_failure_and_never_claims_success`；
- `confirm_panel_names_the_target_and_its_readonly_state`。

**风险**：回收站 API 需要 COM，且 `IFileOperation` 在 STA/MTA 下的行为要实测；
永久删除必须**二次确认**（默认焦点在「取消」上）。

---

### 4.6 F6：多选 / 拖放 / 批量 / 图标（P3，暂不做）

明确推迟，理由写在 §1.3。若将来要做，前置条件是 F5 的失败清单模型 + F4 的内联编辑体验
都已稳定，且要先写一份决策记录（照 ROADMAP §5 的规矩）。

---

## 5. 顺序与里程碑

| 里程碑 | 内容 | 判断 |
|---|---|---|
| **M-F1 名实对齐** | F1（D1–D4 + 顶栏 + 键盘 + 当前文件 + 定位 + 拖动宽度） | 不写盘、不动文档模型；直接把三处「说了没做」补齐，感知最强、风险最低 |
| **M-F2 找得到** | F2（过滤 + 排序 + tooltip） | 与 F1 可并行（都只碰读路径），但 F2-1 的选择模型改动要先落地 |
| **M-F3 能动手（只读）** | F3（右键 + 只读动作族） | 菜单基础设施一次铺好；命令表同源，命令面板白捡 |
| **M-F4 能动手（写）** | F4（新建 + 重命名）→ F5（删除） | 需要拍板；两片必须串行，且都在 F2-1 之后 |

**如果只能做一片**：做 **F1**。它不含任何写盘路径，却一次修掉三处文档与代码不一致
（`.gitignore`、顶栏、键盘），并补上「我在看的文件在树的哪儿」这个每天都会用的动作。

**并行建议**：F1-1（`.gitignore`）与 F1-2/F1-3（顶栏 / 键盘）互不相干，可并行；
F2 的排序需要改 `DirReader` 契约（§4.2 风险），不要与 F1-1 同时动 `read_layer` 那一处。

---

## 6. 代码落点（改动地图）

### 6.1 `crates/shell/src/filetree.rs`（纯逻辑，最先动）

- `Tree::row_of_path(&Path) -> Option<usize>`（F2-1；`node_of` 只找目录，不能复用）；
- `Tree::reveal(&Path, fs, caps) -> RevealReport`（F1-5）：逐层 `toggle` + 有界；
- `Tree::row_count_at_depth` / `Tree::collapse_all()`（F1-2 的 `⊟`）；
- `Entry` / `TreeRow` 增加 `mtime` / `len`（F2-3，只有排序要用）；
- `read_layer` 增加 gitignore 判据与 `cfg_reads()` 计数器（F1-1）；
- `Node` 增加 `rules: Arc<Gitignore>`（或等价的合并快照）——**缓存**，不是每次重算；
- `TreeHit` 增加 `Header(HeaderKind)`（F1-2）。

### 6.2 `crates/shell/src/app.rs`（接线层）

- `WindowRun::tree_selected` 改类型（F2-1）—— 涉及 20 多处读写，**单独一片提交**；
- `refresh_tree` 喂给 `TreePanel` 的新字段：`title` / `current` / `filter` / `tooltip`；
- `tree_click` / `tree_move` / `tree_expand` 之外新增 `tree_context` / `tree_reveal` /
  `tree_header_click` / `tree_filter_*`；
- `key_ops` 的 `NavigationFocus::Tree` 分支扩键（D3、F3 的快捷键）；
- `WndProc`：侧栏右缘 `WM_SETCURSOR`（水平缩放箭头）+ 拖动状态机（照预览分隔条写）。

### 6.3 新模块 `crates/shell/src/tree_ops.rs`（F4/F5）

纯逻辑 + 一层薄壳，形状照 `crates/shell/src/save*.rs` 的既有做法：

| 层 | 内容 | 能不能单测 |
|---|---|---|
| 纯逻辑 | 名字校验、冲突改名、大小写两步改名计划、失败清单聚合 | ✅ 全在 `cargo test` |
| 薄壳 | `CreateFileW` / `CreateDirectoryW` / `MoveFileExW` / 回收站 | 用 trait 替身计数（照 `DirReader` 的先例） |

Win32 绑定放 `crates/platform/src/win32.rs`（那里已有 55 KB 的薄封装），
`tree_ops` 只依赖 trait —— 与 `filetree::DirReader` 同一条纪律：
**「不读目录」不是承诺，而是一条能红的断言**。

### 6.4 `menu.rs` / `commands.rs` / `keymap.rs`

- `menu.rs`：`TREE_CONTEXT_MENU` 哨兵 + `tree_context_rows(&CommandContext)`；
  四处 `popup_rows` 分派点（`app.rs` 里 21370 / 21647 / 28383 附近的 match）要同时加 arm，
  否则「菜单画得出来、点了没反应」；
- `commands.rs`：见 §8 的增量表；`Command::ops()` 的 `match` 不穷尽会**编译失败**，
  这是本仓库刻意的设计；
- `keymap.rs`：新的 `Action` 变体 + `default_chord` + README / 手册的键表（三处同源）。

### 6.5 `settings_schema.rs` + `settings_page.rs`

见 §7。**每加一条**都要：`SPECS` 一条 + 页面一行（`add_raw`）+ `display_value` 一个分支
+ `apply_setting_live` 一个 arm + 手册 §8 一行 + README 计数 +1。

### 6.6 `view.rs` 与像素断言

- `TreePanel` 新字段全部在 `draw_tree_panel` 里有对应的绘制；
- 顶栏、当前文件底色、过滤行、tooltip、右键菜单各加一条内存 DIB 像素断言
  （`crates/shell/src/view/pixel_tests.rs` / `chrome_pixel_tests.rs` 的既有形状）；
- `PDC_DEBUG_TREE=1` 的日志扩一列：`header=1 current_row=Some(3) filter="rs" hits=12`
  —— 真窗口取证靠它，不靠人眼。

---

## 7. 设置项增量

| key | 类型 / 范围 | 默认 | 生效 | 说明 | 属于 |
|---|---|---|---|---|---|
| `tree.sort` | Enum{`name`,`name_desc`,`mtime`,`size`} | `name` | 立即 | 已读层排序；不读盘 | F2-3 |
| `tree.sort_dirs_first` | Bool | `true` | 立即 | 目录优先（关掉 = 纯按名混排） | F2-3 |
| `tree.reveal_active` | Bool | `false` | 立即 | 切换标签时自动在树中定位（会读盘，故默认关） | F1-5 |
| `tree.confirm_delete` | Bool | `true` | 立即 | 删除前确认（目录 / 只读项**恒确认**，不受此开关影响） | F5 |
| `tree.delete_to_recycle_bin` | Bool | `true` | 立即 | 关掉 = 永久删除（配合 `Shift+Delete`） | F5 |

> ⚠️ **顺带修一个口径问题**：README 里「设置页可改 N 项」现在有**两个数**
> （正文 §设置页写 56，快捷键表写 55），而 `settings_schema::SPECS` 实际是 57 个键。
> 本计划不手改这个数字，而是提议加一条 conformance 断言：**README 的计数必须等于
> 设置页实际可改行数**，把「加一项设置要改两处、而没有东西在读」这个病一次性治掉
> （与 `readme_document_index_covers_every_research_report` 同一个思路）。

---

## 8. 命令与快捷键增量

| 命令（`Command` 变体） | 默认键 | 作用域 | 说明 |
|---|---|---|---|
| `TreeRefresh` | 顶栏 `⟳` / 面板 `F5` | 树 | 重读已加载层（不是全树重扫） |
| `TreeCollapseAll` | 顶栏 `⊟` / `Ctrl+Shift+←`（树焦点） | 树 | 只折叠，不丢缓存（再展开零 IO） |
| `TreeRevealActive` | `Ctrl+Alt+R` | 全局 | 活动标签的路径 → 展开祖先 → 选中 |
| `TreeFilter` | `/`（树焦点） | 树 | 聚焦过滤框；`Esc` 清空并回到树 |
| `TreeNewFile` | — | 树 | 右键 / 命令面板 |
| `TreeNewFolder` | — | 树 | 同上 |
| `TreeRename` | `F2`（树焦点） | 树 | 见下方冲突说明 |
| `TreeDelete` | `Delete`（树焦点） | 树 | 回收站；`Shift+Delete` 永久 |
| `TreeCopyPath` | `Ctrl+Shift+C`（树焦点） | 树 | 复制完整路径 |
| `TreeCopyRelativePath` | — | 树 | 以**该行所属根**为基准 |
| `TreeRevealInExplorer` | — | 树 | `explorer.exe /select,<path>` |
| `TreeSearchInFolder` | — | 树 | 以该目录为**包含**过滤打开项目搜索 |
| `TreeAddAsRoot` | — | 树 | 目录行 / 根行右键；复用 `Workspace::add_root` 的拒绝理由 |

**键位冲突与处理（必须写进 `keymap.rs` 文档与手册）**：

| 键 | 现有含义 | 新含义 | 处理 |
|---|---|---|---|
| `F2` | 下一处书签（切片 A3） | 树焦点下 = 重命名 | **按焦点分派**；现有断言 `key_ops(K::VK_F2.0, …) == BookmarkJump` 要改成「文档焦点下」的版本（这是本计划唯一会改既有断言的键位改动） |
| `Delete` | 正文里删一个字符 | 树焦点 = 删除文件 | 同上，按焦点分派 |
| `Ctrl+A` | 正文全选 | 树焦点 = 全选行（只到 F6 才需要） | 推迟到 F6 |
| `Home` / `End` / `PgUp` / `PgDn` | 正文行首尾 / 翻页 | 树焦点 = 行首尾 / 翻页 | D3 一并做，正文行为不变 |
| `Ctrl+Shift+C` | 无 | 树焦点 = 复制路径 | 与「复制文件到剪贴板」区分开，避开 `Ctrl+C` |

---

## 9. 验收与文档固定动作

### 9.1 每一片的固定动作（照 ROADMAP §7.1）

1. **先写能造红的断言**：单测 / 集成测试 / 真进程探针，至少一条在旧代码上失败；
2. 再写实现；涉及 UI 的补内存 DIB 像素断言；涉及读量的补「读了几次」的计数器断言；
3. 跑 `cargo test --workspace --locked`、`run.ps1 -Verify`、conformance；
4. 更新 README「已实现 vs 未实现」、`docs/USER-MANUAL.md` §4.3、`CHANGELOG.md`、本文的状态；
5. 把新的边界写进「不能干什么」，不留在口头。

### 9.2 复跑命令

**日常验证（每次提交都跑）**——只含无窗口的东西：

```powershell
cargo test --workspace --locked                     # 全绿（含像素断言与 conformance）
pwsh -NoProfile -File run.ps1 -Verify               # 含性能硬断言
$env:PDC_DEBUG_TREE=1; .\target\release\editor.exe --open-sidebar .   # rows_drawn / fs_reads（无鼠标操作）
```

**按需验证（只在用户报告问题时跑）**——这些会抢前台 / 挪真实鼠标 / 重拍截图，
跟着日常验证跑就是干扰正在用电脑的人：

```powershell
pwsh -NoProfile -File docs\verify-cursors.ps1 -OnRequest   # 光标语义；改动命中判据后才跑
pwsh -NoProfile -File docs\capture-screenshots.ps1         # 重拍 fig-08 / fig-09 / fig-25（图像变化时才跑）
```

**新增探针 `docs/verify-filetree.ps1`**（本计划唯一的「新验收装置」）：
起一个真窗口读 `PDC_DEBUG_TREE=1` 的输出，逐条对照**手写期望**。
它与 `verify-cursors.ps1` 同一纪律：**缺省不动任何东西**，必须加 `-OnRequest` 才跑 ——
所以它只用于「用户报告文件树的具体现象」或「改动树几何 / 命中判据」之后。

| 场景 | 断言 |
|---|---|
| `--open-sidebar <探针目录>` | `rows_drawn` = 根 + 可见项数；`.gitignore` 排除项**不在**其中 |
| 打开前后 | `fs_reads` 增量 = 1（只读根一层），不是 0 也不是 2 |
| 拖动侧栏右缘 | 面板宽从 240 → 拖动值；松手后 `settings.txt` 里有 `sidebar.width=<值>` |
| 切换标签到 `docs\guide.md` | `current_row` 指向那一行；未展开时先展开祖先 |
| 尺寸 / DPI | 150% 下顶栏、行高、箭头位置按 `scale` 缩放（照 `verify-cursors.ps1` 的取数方式） |

### 9.3 文档同步清单

| 文档 | 改什么 |
|---|---|
| `docs/USER-MANUAL.md` §4.3 | 每一片的新行为；**先修 D1 那一句假话** |
| `README.md` | 「已实现 vs 未实现」的**文件树**行、快捷键表、设置页计数（§7 的 ⚠️） |
| `SPEC.md` FR-6.1 | 把「懒加载 + 键盘」扩成「懒加载 + 顶栏 + 过滤 + 排序 + 定位 + 右键菜单（只读/写分列）」 |
| `ROADMAP.md` | 新增切片 **I：文件浏览器**，与本文件互链 |
| `CHANGELOG.md` | 每片一条，含「哪条断言能红」 |
| `docs/RELEASE-NOTES-*.md` | 用户可见变化 + 已知边界（尤其「文件操作无撤销」） |

---

## 10. 风险与开放问题

| # | 风险 | 现状 | 先验证什么 |
|---|---|---|---|
| 10.1 | `.gitignore` 判据与「一次 `read_dir`」断言冲突 | 未实现 | 用 `read_dir` 结果里的 `.gitignore` 条目做存在性判断（零额外 IO）；实测「1000 个 .gitignore 的仓库」展开 20 层时的解析耗时 |
| 10.2 | 排序要 `mtime` / `size` → `DirReader` 契约变更 | 未实现 | 让 `RealFs` 用 `read_dir` 已给的属性（不额外 stat）；`FakeFs` 可控 |
| 10.3 | 回收站 API（`IFileOperation`）与 COM 线程模型 | 未实现 | 实测 STA 下 `IFileOperation` 能否在消息循环里同步等待；退路是已废弃但可用的 `SHFileOperationW` |
| 10.4 | 内联重命名的 IME composition 位置 | 未实现 | 现有 `tsf.rs` / `ime.rs` 只服务正文与输入条；验证「输入框在树行上」时 IMF 候选窗跟着走 |
| 10.5 | 重命名 / 删除与已打开文档 | `Buffer::set_path` 已有，但没有「文档被删」状态 | 列出要一起更新的东西：标签路径、保存目标、`.pdindex` 侧车、最近文件、会话、书签 |
| 10.6 | 自己写盘 vs 监听器双刷新 | `tree_watch` 每根一个 | 決定「操作后抑制一次事件」的实现点（对比 `save` 的 re-bless 做法） |
| 10.7 | 文件操作无撤销 | 无 | 明写「不进撤销栈」，并把回收站当作唯一回退路径；要不要做「最近 N 次改名可回滚」是另一个决定 |
| 10.8 | 长路径 / UNC / junction 环 | `read_dir` 循环展开会无限增长 | 深度上界（展开 64 / 定位 64）+ 节点数上界 + 对 junction 的实测 |
| 10.9 | 过滤 20 万行已加载条目的耗时 | 未实现 | 只在已加载行上做，命中上限 500；实测 2 万行过滤 < 16 ms |
| 10.10 | 无障碍 | 自绘 UI 全场 | 树的 role / 名称 / 展开态对读屏的可访问性；与既有「无障碍」风险同列 |

---

## 11. 需要拍板的决策点（带推荐）

| # | 问题 | 选项 | 推荐 |
|---|---|---|---|
| 1 | **目标范围**：只补导航，还是补到能管理文件？ | (a) 只做 F1–F3；(b) 再加 F4；(c) 全做 | **(a) 先交付**，F4/F5 单独拍板。理由：README 的产品收敛是「阅读器」；F4/F5 会引入写盘、IME、回收站、COM 四条新风险线，而它们对「读 AI 写的东西」没有帮助 |
| 2 | `.gitignore` 口径 | (a) 只读根级；(b) 逐级合并（与项目搜索同一判据） | **(b)** —— 手册已经写着「逐级合并」，改文档比改代码更贵；且 `gitignore.rs` 的解析器现成 |
| 3 | 删除语义 | (a) 回收站 + 确认；(b) 永久删除 + 二次确认；(c) 不做 | **(a)**，`Shift+Delete` 才是永久 |
| 4 | 树焦点下 `F2` / `Delete` 覆盖 | (a) 按焦点分派；(b) 换别的键 | **(a)** —— 用户从资源管理器过来时，这两个键的肌肉记忆就是改名 / 删除；代价是改一条既有断言（§8） |
| 5 | 过滤框的作用域 | (a) 只过滤已加载行；(b) 过滤时全库扫描 | **(a)** —— (b) 会违反不变量 1 的精神，而且 `Ctrl+P` / `Ctrl+Shift+F` 已经在做那件事 |
| 6 | 只读工作区（`reader.default_read_only`）下允许文件写操作吗？ | (a) 不允许（与编辑口径一致）；(b) 允许 | **(a)** —— 只读会话里给第二个文件写能力，正是切片 D 反复拒绝的那种不一致 |

---

## 12. 关联文档

- [ROADMAP.md](../ROADMAP.md) — 切片 I 的进度与优先级以它为准；
- [SPEC.md](../SPEC.md) FR-6.1 / FR-6.4 — 文件树的需求与「懒加载」铁律；
- [docs/USER-MANUAL.md](../docs/USER-MANUAL.md) §4.3 — 用户可见行为（**当前有一句与代码不符**，见 D1）；
- [README.md](../README.md) — 能力表、快捷键、已知限制；
- [research/phase-3/PLAN.md](phase-3/PLAN.md) — 文件树的原始设计与「启动零读取」的由来；
- [research/phase-3/RESULTS-batch-2.md](phase-3/RESULTS-batch-2.md) — 那一批的实测口径；
- [research/SETTINGS-PLAN.md](SETTINGS-PLAN.md) — 新增设置项要守的可发现 / 可解释 / 可持久化原则。

---

## 13. 一句话

> **先把「说了没做」补上（`.gitignore`、顶栏、键盘），再把「找不到」补上（定位、过滤、排序），
> 然后把菜单这一层铺好只给只读动作用；新建 / 重命名 / 删除是另一件事 —— 它需要先拍板，
> 因为它把「阅读器」变成「文件管理器」，而那个身份是 README 第 107 行明确不要的。**
