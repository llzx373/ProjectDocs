# 阶段六 需求与设计 —— 窗口 chrome：标题栏多标签页 + 菜单栏 + 工具栏

> **这份文档是需求与设计，不是成果。** 它写「要什么、为什么这么定、怎么算做完」。
> 实测数字将来落在同目录的 `RESULTS-*.md`，不写回这里。
>
> 制定时间：2026-11-25。基线提交 `c6217d5`（阶段五批次 5 收尾），
> `cargo test --workspace` 1609 passed / 0 failed，`-Verify` 10 项全过。
> 现状数字以 [phase-5/RESULTS-ui-pixels.md](../phase-5/RESULTS-ui-pixels.md) 与
> [README](../../README.md) 为准。

> **状态（2026-11-27 更新）：批次 −1 / 0 / 1 / 1c / 2 / 3 / 4 / 5 / 6 全部交付。**
>
> | 批次 | 状态 |
> |---|---|
> | **−1 文档与断言的既有分叉** | ✅ **已交付** |
> | **0 探针与基线** | ✅ **已交付** —— **配方定为候选 A，Plan B 不触发** |
> | **1 自绘标题栏（窗口层 + 几何）** | ✅ **已交付**（含 §2.3.1 单文档「活动标题单元」） |
> | **1c 三个用户可见缺陷（窗口层）** | ✅ **已交付** —— 启动黑窗 / 最大化排版错位 / 标题栏拖不动，取证见 [RESULTS-batch-1c.md](RESULTS-batch-1c.md) |
> | **2 多标签页迁入标题行（FR-8.3 / 8.3a）** | ✅ **已交付** —— 关闭格 / 中键 / `Ctrl+1…9` / 标签右键 / 溢出列表 / 单文档标题单元；见 [RESULTS-batch-2.md](RESULTS-batch-2.md) |
> | **3 菜单栏（FR-8.4 / 8.7）** | ✅ **已交付** —— 六张菜单、`Alt`/`F10`/助记键、鼠标与键盘导航、冻结上下文、真窗口取证与像素验收见 [RESULTS-batch-3.md](RESULTS-batch-3.md) |
> | **4 工具栏（FR-8.6）** | ✅ **已交付** —— 八个图标 + 中文标签、hover/按下/禁用、路径条、三档收缩、与菜单同一份可用态；见 [RESULTS-batch-4.md](RESULTS-batch-4.md) |
> | **5 标签拖拽排序（FR-8.12）** | ✅ **已交付** —— 4 px 阈值、2 px 落点线、`move_buffer`、`Esc`/失焦/拖出取消；见 [RESULTS-batch-5.md](RESULTS-batch-5.md) |
> | **6 缺省 modern + 收尾** | ✅ **已交付** —— 缺省翻转、`--help` / README / SPEC 同步、全量复测与 `run.ps1 -Verify` 全绿；见 [RESULTS-chrome.md](RESULTS-chrome.md) |
>
> **批次 1c 一节不是 PLAN 原有的批次**：它是「批次 1b 上线后用户点出来的三件事」。
> 三条都落在**窗口层**（PE 子系统 / `WM_NCCALCSIZE` / `WM_NCHITTEST`），
> 与批次 2 之后的菜单栏、工具栏没有依赖关系，所以先修再往下走。
>
> **批次 1 的结论**（详细取证见那里的提交说明与 `crates/shell/src/chrome.rs`）：
>
> 自绘标题行**已上屏且可用**，`--chrome=modern` 是 opt-in（缺省仍是 `classic`，
> 与批次 1 之前逐字节一致）。三条实测：
>
> ```text
> --chrome-probe --chrome=modern    → title_h=60 / body.top=60 / body.rows=12 / ok=true
> --chrome-probe --chrome=classic   → chrome_h=0  / body.top=0  / body.rows=14 / ok=true
> 真实窗口（192 DPI）                → window=1024x640 == client=1024x640（客户区覆盖整窗）
> ```
>
> **批次 1 抓到并修掉的两个真 bug**（都只有像素级验收能发现）：
>
> 1. **`AppState` 建在第一次 `set_content`**，而 `run_window` 里「建窗之后」那次
>    `chrome_mode` 赋值时状态还不存在 → 首帧按 `classic` 画（`body_h=501px` 在两种
>    模式下**完全相同**，是这个 bug 的唯一指纹）。改为进程级 `CHROME_MODE` atomic，
>    在建窗**之前**写（`WM_NCCALCSIZE` 在 `CreateWindowExW` 期间就到）。
> 2. **行号槽竖带从 `tab_h` 铺起**，而 modern 下 `Frame::tabs` 是 `None` → `tab_h==0`
>    → 整条标题行被行号槽底色刷掉，文件名只剩落在槽右缘之外的几个字符（`hello.md`
>    → `o.md`）。改为从 `body_top`（= `text_top - top_pad`）铺起。
>    所有几何断言、`DrawTextW` 矩形、`DirtyRegion` 当时**全绿** ——
>    只有真画一帧再读像素才看得出。
>
> 实测：`cargo test --release -p projectdocs-shell` → **822 passed / 0 failed**
> （批次 0 之后是 789，本批 +33 条断言）；conformance 20 passed；构建零警告。
>
> 启动 `startup` 基准成对跑（`PDC_CHROME` 切模式、各 15 次取 p50）：
> modern 62.5 ms vs classic 63.6 ms —— **无回归**（本机当时噪声大，
> `t1_us_min` modern 36.5 vs classic 50.7，modern 反而更好）。
>
> **仍未验证**：DWM 阴影与 Aero Snap（批次 0 就记着探针测不到，需人眼验收）。

> **批次 0 的结论**（完整实测见 [RESULTS-batch-0.md](RESULTS-batch-0.md)）：
>
> 候选 A 成立、候选 B 不成立。三条缺一不可的修正：
>
> ```text
> WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
> + WM_NCCALCSIZE(wParam=TRUE) 返回 0
> + ShowWindow 之后补 SetWindowPos(SWP_FRAMECHANGED)     ← 少了它客户区就是不对
> + 最大化按 (窗口 - 工作区) / 2 现算内缩                 ← SM_CXSIZEFRAME 不可用
> ```
>
> 实测：正常态客户区 **900×600 = 整窗**；最大化 **3840×2064 = 工作区**。
> **阴影与 Aero Snap 探针测不到**（DWM 属性本机不支持、Snap 要真实拖动），
> 由批次 1 的人眼验收负责，失败则触发 §7 的 Plan B。
>
> **批次 −1 交付了什么**（三项都是既有问题，不引入新行为）：
>
> 1. `tabbar.rs` 模块文档 / `ScrollOp::CycleTab` / `ScrollOp::ToggleSidebar`
>    三处曾写「`Ctrl+Tab` / `Ctrl+W` / `Ctrl+B` 不被模式拦截吞掉」，而 `key_ops`
>    实际把它们吞掉 —— 改成按代码描述，并加
>    `intercepting_modes_swallow_tab_and_sidebar_keys` 守着（造红：去掉搜索条拦截 → 红）。
> 2. `ui_fields()` 补齐批次 2.1 漏掉的 `tree_bg` / `tree_fg` / `tree_error_fg`
>    （17 → **20**），并加 `every_ui_colour_field_is_covered_by_the_bgr_assertion`
>    用**穷举解构**在编译期拦住「加字段忘改断言表」（造红：加一个字段 → E0027）。
> 3. README 的「5×13 项 BGR 断言」改成 **5×20**，`theme.rs` 里两处过时计数同步。
>
> 实测：`cargo test --release -p projectdocs-shell` → **789 passed / 0 failed**
> （批次前 787，+2 条断言）；conformance 20 passed；构建零警告。

---

## 0. 一句话

**把「窗口的边框」从系统手里拿回来，让标题栏、菜单栏、工具栏成为同一条自绘 chrome，
并把多标签页搬进标题栏那一行。**

它解决的问题不是「好看」，而是三条已经写在代码里的债：

1. 标签栏现在占正文区**顶部 26 px**，而且**让位**给关窗面板 / 备份提示 / 输入条 / 搜索条
   （`tabbar::tabbar_visible`）。用户按 `Ctrl+F` 的那一瞬间，三个标签会整条消失 ——
   那是「两者不共存」那条决策的必然代价，而它只是为了省 26 px。
2. `refresh_tabs` 在**只有一个文档时不画标签栏**（`app.rs:10213`）。那条判断当年成立
   （「一个标签不告诉用户任何事」），但它让「标签栏」不能成为稳定的 UI 锚点 ——
   比如「拖一个文件到这里」「右键看路径」都没有落脚点。
3. 全窗口**没有一个菜单**。全部键位（README「快捷键」那张表，50+ 行）只存在于文档里；
   用户要么背下来，要么翻文档。`Ctrl+W`、`Ctrl+Shift+L`、`Alt+E` 这类组合
   对第一次用的人**不可发现**。

这三条都不是缺陷，它们都是当初「一次只动一层」的合理取舍。现在多文档、
多光标、软换行都落地了，把 chrome 补上是自然的下一步。

### 与四条铁律的对照

| 铁律 | 本阶段怎么守 |
|---|---|
| 高亮是纯装饰 | 不碰它。chrome 也不参与任何编辑决策（`commands` 只产出 `ScrollOp`） |
| **打开只建结构，不读内容** | chrome 的绘制**零文件 IO、零目录 IO**；菜单可用态只读内存状态。`NFR-8.5` 用「打开菜单期间 `Document` 读字节数 = 0」把它变成断言 |
| 降级可逆、分级、可见 | `--chrome=classic` 是**完整**回退（走今天那条路径，一行不改），不是「部分降级」 |
| AI 接口优先于插件系统 | 菜单/工具栏不新增任何 CLI 能力；新增的唯一机器可读入口是 `--chrome-probe` |

### 已拍板（2026-11-26）

| 决策 | 结论 |
|---|---|
| **自绘标题栏** | **做**（Plan A）；批次 0 探针若证明阴影/吸附不可兼得，按 §7 触发 Plan B |
| **单文档时的标签** | **不显示标签槽位**：标题行画「活动标题单元」（脏标记 + 文件名 + 关闭格），设计与判据见 §2.3.1 |
| **工具栏文字标签** | **始终显示**（图标 + 文字），永不成「只有图标」的形态（8.6.8） |
| **窗口最小尺寸** | **360×200 逻辑像素**（`WM_GETMINMAXINFO`）；200% DPI 下正文 10 行**接受**，`body_rows ≥ 8` 为硬断言 |
| **是否新开 `chrome` 基准** | ⏳ 待定，见 §8.1 |

---

## 1. 开工前必读：九条核实结论

每条都对着源码核过。**凡是「今天不存在」的，都不要按「改一下」估工时。**

### 1.1 窗口是**系统标题栏**，而且四个关键消息今天都**没有分支**

- `crates/platform/src/win32.rs:370`：`CreateWindowExW(..., WS_OVERLAPPEDWINDOW, ...)`，
  **没有菜单**（`hMenu` 传 `None`，`SetMenu` 全仓库从未调用）。
- 全仓库 grep 的结果：`WM_NCCALCSIZE` / `WM_NCHITTEST` / `WM_SYSKEYDOWN` / `WM_SYSCHAR` /
  `WM_DPICHANGED` / `WM_ACTIVATE` / `WM_MOUSELEAVE` **七个分支都不存在**。
  `wnd_proc` 的注释自己写着「其余消息一律交回 `DefWindowProcW` —— 包括 `WM_NCHITTEST`
  这类『不处理就没法拖窗口』的系统消息」（`app.rs:6949`）。
- 直接后果：**自绘标题栏不是加三行绘制，是接管窗口的非客户区**。这是本阶段唯一的
  「未知区」，所以有批次 0 的探针与 Plan B（§7）。

### 1.2 标签栏在**正文区顶部**，并且**让位**给四个占者

`tabbar` 模块文档（`crates/shell/src/tabbar.rs:40`–73）与 `TopChannel::ORDER`
（同文件 243）把层级写死：关窗面板 > 备份提示 > 输入条 > 搜索条 > **标签栏（永远输）**。
`layout()` 在 `top_channel.is_some()` 时返回空布局，`hit_test` 因此对任何坐标都给 `None`。

**本阶段要拆掉的正是这条**：标签搬去标题行之后，它与正文顶部通道**不在同一块像素上**，
「让位」这个概念对标签栏不再成立。`tabbar_visible` 与
`the_tab_bar_yields_to_every_occupant_of_the_top_channel` 那条测试要**删掉**，
而不是「改成恒真」—— 保留一个恒真的判据等于留一条假断言（阶段三方法论第 1 条）。

### 1.3 只有一个文档时**不画**标签栏 —— **本阶段保留这条规则**

`refresh_tabs`（`app.rs:10211`）第一件事是 `if run.documents.len() <= 1 { tabs = None }`。

**决策（2026-11-26 拍板）：保留。** 标题行仍然常驻（它承载窗口控件与拖拽空白），
但**只有一个文档时不画标签槽位**，那一行留给「标题文字 + 窗口控件」。
于是 `refresh_tabs` 的判据一行不改，`--chrome=classic` 与 `--chrome=modern` 在这条上**同规则**。

**那单文档时标题行画什么**（这是本规则带来的唯一新问题，设计在 §2.3.1）：

```
 ┌──────────────────────────────────────────────────────────────────────┐
 │ ◆ a.txt — F:\srcs\docs          ← 活动标签的标题文字（无标签槽位）  [▾][－][□][×] │
 └──────────────────────────────────────────────────────────────────────┘
```

它复用**活动标签那套绘制**（脏标记格 + 文件名 + 关闭格），只是不留槽位边框与活动/非活动对比 ——
用户看到的是「一个标签的内容铺满整条」。这样：
① 单文档与多文档之间切换时，标题文字**不移动**（它的左缘始终是脏标记格）；
② `Ctrl+W` / 关闭格在两种情况下位置相同；
③ 不新增第二条「标题文字」绘制路径。

**顺带的好处**：8.1.7「标题行不画 `ProjectDocs — 路径`」这条需求有了明确的替代物 ——
单文档时标题行显示文件名 + 路径条仍在工具栏；多文档时显示标签。

> 代价（如实记）：单文档时**看不到** `Ctrl+1` 的目标、也没有标签右键菜单 ——
> 但那时没有「其它标签」可选，右键菜单里两项（复制文件名 / 复制路径）在
> 「文件」菜单里没有对应项。代价可接受：这正是阶段三 1.2 当年那条判断的语义。

### 1.4 `tabbar::layout` 挤不下就**不画**，没有溢出入口

`app.rs`/`tabbar.rs:378`–392：等宽、`MIN 72` / `MAX 220`、放不下一个完整标签就 `break`。
于是 40 个标签塞进 400 px 时**第 6 个之后的标签根本不存在**（有单测钉着这个行为）。
本阶段必须补：溢出按钮 + 下拉列表 + **活动标签必在可见窗口内**（§2.4）。

### 1.5 脏区域只有三个开关，`invalidate` 最多发 **2 个**矩形

`dirty::DirtyRegion { body, status_bar, whole_window }`（`dirty.rs:35`），
`invalidate()`（`app.rs:11186`）按 `body` / `status_bar` 生成矩形。
加三行 chrome 之后，**这条「滚动只重画正文」的纪律必须保持**，而 chrome 要有自己的开关
（否则「切标签会整窗重画」或「滚动会重画菜单栏」二者必有一）。

### 1.6 `page_rows` **没有扣标签栏高度**（既有已知偏差）

`WM_SIZE` 里 `rows = rows_for_height(h - status_h, line_h)`（`app.rs:7202`），
而 `draw_frame` 把正文下移了 `tab_h`（`view.rs:1649`）。现有注释（`view.rs:1642`–1644）
如实写着：「版本 A 多排一行、只画得下少一行，最后那一行被 `max_rows` 裁掉」。
chrome 变成三行（84 px）之后这个偏差**不能再留** —— 它会变成「PageDown 少走两行」。
本阶段把它改成 `rows_for_height(body.height, line_h)`，并补一条断言（§4.3）。

### 1.7 输入全部走邮箱，且已有**四层**模式拦截（顺序以代码为准，不以注释为准）

`ScrollOp`（`app.rs:7266`）+ `post_request` + 主线程 `run_op`。`key_ops` 是纯函数
（`app.rs:7698`），拦截顺序写死在它内部（**这是实际顺序，按源码行号排**）：

| 序 | 行 | 层 | 它 return 之后，后面的一切都不执行 |
|---|---|---|---|
| 1 | 7702 | `Ctrl+G` 输入条 | 只认 `Return`/`Esc`/`Backspace`，**其余全吞** |
| 2 | 7734 / 7748 / 7764 | `Ctrl+Shift+F` / `O` / `V` | 三个「侧栏与预览」的开关，**排在拦截之前**（它们不住在顶部通道） |
| 3 | 7773–7800 | 预览 / 大纲的 `Esc`、`Shift+Alt+1/0` | 只在自己开着时生效 |
| 4 | 7804 | 结果列表 | `Esc`/`Enter`/`↑↓`/`PgUp/PgDn`，**其余照常进正文** |
| 5 | 7816 | 关窗确认面板 | 只认 `S`/`N`/`Esc`，其余全吞 |
| 6 | 7844 | 搜索条 | 除自己的键位表外全吞 |
| 7 | 7895 | 快速打开 | 除自己的键位表外全吞 |
| 8 | 7920 | `F6` | — |
| 9 | 7924+ | 正文 | — |

### 1.7a **一条既有的文档与代码分叉（本阶段必须先修）**

三处文档说「`Ctrl+Tab` / `Ctrl+W` / `Ctrl+B` 不被模式拦截吞掉」：

- `crates/shell/src/tabbar.rs:71`–73（α：「让位只影响像素，不影响 `Ctrl+Tab` / `Ctrl+W`」）
- `ScrollOp::CycleTab` 的文档（`app.rs:7357`–7361，β：「它**不**被模式拦截吞掉」）
- `ScrollOp::ToggleSidebar` 的文档（`app.rs:7379`–7385，γ：「输入条 / 搜索条 / 关窗面板
  开着时 `Ctrl+B` 仍然开关侧边栏」）

**代码的实际行为与此相反**：输入条（7702）、关窗面板（7816）、搜索条（7844）、
快速打开（7895）四层都在 `Ctrl` 组之前 `return`，所以那三个键在这四层里**都被吞掉**。
而且 `app.rs:7975`–7983 的注释把这件事写得很清楚，还给了理由（「输入条开着时用户正在
输入一个行号，那时切标签会让『按 Enter 跳到哪一行』这个问题的对象消失」）——
**代码是对的，那三处文档是错的**（它们描述的是设计意图，不是实现）。

**本阶段怎么处理**：

1. 先做一次**独立的文档修正提交**（`docs:` 前缀，不改代码），把 α/β/γ 三处改成
   「在输入条 / 关窗面板 / 搜索条 / 快速打开四层里被吞掉，理由是……」，
   并补一条 conformance 测试：`key_ops` 对这四种模式下的 `Ctrl+Tab` 返回空
   （这条测试今天就能写，写完立刻绿 —— 它守的是「文档从此不再说反」）。
2. 然后菜单层**按代码的真实顺序**插入（§2.9）—— 不按那三处文档的描述插。
3. 若本阶段决定**改变**这个行为（例如让菜单层里 `Ctrl+Tab` 生效），那是**行为变更**，
   要走 §6「明确不做」之外的一个独立决策，不能顺手改。

> 这条分叉本身就是「一条不会红的断言等于没有断言」的又一个实例：那段代码从来没有
> 测试去断言「四种模式下 `Ctrl+Tab` 被吞」，所以文档可以随便说，谁都不会红。

### 1.8 主题是 `UiColours` + 5 套，像素测试通道已经存在

- `theme.rs:70` 的 `UiColours` 有 **20 个**字段（含 `tabbar_bg` / `tab_active_bg` /
  `tree_bg` 等）；`tree_bg` 与 `tabbar_bg` 相等是**设计意图**，有注释与对拍测试（`theme.rs:122`–128）。
- **一条顺带发现的既有缺口**：`UiColours` 有 20 个字段，而 BGR 断言
  `ui_fields()`（`theme.rs:533`）只列了 **17** 项 —— 批次 2.1 加的
  `tree_bg` / `tree_fg` / `tree_error_fg` **从未进入那条断言**。README 里写的
  「5×13 项 BGR 断言」也是旧口径（实际 17）。本阶段要做到：
  ① 先把漏掉的 3 项补进 `ui_fields()`（17 → 20）；
  ② 再加本阶段的 8 项（20 → **28**）；
  ③ README 那一句同步成 28。
  ①②③ 各是一次独立的小提交，**不混进功能提交** —— 混在一起会让「新增了哪 8 个颜色」
  这件事在 diff 里看不出来。
- `crates/conformance/tests/docs.rs` 的 `the_five_themes_are_admitted_everywhere` 查的是
  `highlight::theme::ALL` 的表长（5），**不查 `UiColours` 的字段数** —— 所以它不会因为
  新增字段而红；会红的是 `theme.rs` 自己的 `ui_fields` 与 README 的文字（§4.11）。
- `view/pixel_tests.rs` 已有 `Canvas`（`CreateDIBSection` + 读 BGRA）与 `ink()`，
  本阶段的像素验收直接复用它，**不新建第二套画布**。

---

## 2. 功能性需求（FR-8）

> 编号规则：`SPEC.md` 现有 FR-1…FR-7。本阶段新增 **FR-8**（窗口 chrome）。
> 定稿后这批行要**并入 `SPEC.md` §2.8**（批次 0 的文档交付项），本文不直接改 SPEC。

### 2.0 布局与层次（先定这个，其余全部依赖它）

```
 ┌──────────────────────────────────────────────────────────────────────┐
 │ [8][ ◆ a.txt ×][ b.txt* ×][ c.txt ][        ← 标签区（可拖拽排序）     ][▾][－][□][×] │ 0  ← 标题行 30
 ├──────────────────────────────────────────────────────────────────────┤
 │ 文件(F)  编辑(E)  选择(S)  搜索(N)  查看(V)  转到(G)                   │ 30 ← 菜单栏 24
 ├──────────────────────────────────────────────────────────────────────┤
 │ [保存] [撤销][重做] │ [文件树][换行][预览] │ [查找][项目搜索]   F:\srcs\a.txt │ 54 ← 工具栏 30
 ├──────────────────────────────────────────────────────────────────────┤
 │  行号 │ 正文 ……                                                        │ 84 ← body
 │       │                       （顶部通道：关窗面板 / 备份提示 /        │
 │       │                        输入条 / 搜索条，仍然在 body 内 y=0）    │
 ├──────────────────────────────────────────────────────────────────────┤
 │ 状态栏                                                                │ h-34
 └──────────────────────────────────────────────────────────────────────┘
```

| 带 | 96 DPI 高度 | 200% DPI | 内容 | 谁画 |
|---|---:|---:|---|---|
| 标题行 | **30** | 60 | 多文档：标签槽位 + 溢出钮；单文档：活动标题单元（§2.3.1）；右侧 3 个窗口控件 | `view::draw_title_row` |
| 菜单栏 | **24** | 48 | 6 个顶级菜单项 | `view::draw_menu_bar` |
| 工具栏 | **30** | 60 | 8 个按钮 + 分隔线 + 右侧路径条 | `view::draw_toolbar` |
| body | 余量 | 余量 | 侧栏 / 正文 / 顶部通道 / 浮层 | 既有 `draw_frame` 路径 |
| 状态栏 | 34 | 68 | 不变 | 不变 |
| **chrome 合计** | **84** | 168 | | |

**200% DPI 的正文预算（硬指标 NFR-8.8）**：默认窗口 1024×640（物理像素），
640 − 168 − 68 = **404 物理像素**，行高 40 → **10 行**。`--chrome=classic` 时是
640 − 52 − 68 = 520 → 13 行。所以：

- 默认窗口尺寸**本阶段不改**（改高度会改 `first_paint` 与 `DwmFlush` 的面积，
  与 T1 混在一个测量里 —— 那是阶段一 §3.1 反复吃亏的坑）。
- 三行高度是**常量表**（`chrome::TITLE_H` 等），不是每帧测量出来的。
  与 `TAB_DIRTY_SLOT` / `TREE_ARROW_SLOT` 同一条理由：恒定布局让命中与绘制不会差半个字。
- 若某天要「紧凑模式」，那是**改这张表**，不是加一个开关。

**为什么标题行 30 / 菜单栏 24 / 工具栏 30**：

- 标题行 30 = Windows 标准 caption 按钮高（30）在 96 DPI 下的口径。
  里面标签 24 高（上下各留 3），于是标签的圆角/底色不会顶到窗口上缘。
- 菜单栏 24 与 `PROMPT_HEIGHT`（28）同一量级、略矮：它是常驻 chrome。
- 工具栏 30 装得下 24 高的按钮与 16×16 图标（上下各 3）。
- 三者之和 84 是「再高就会在 200% DPI 上开始难受」的那一档（§2.0 的预算）。

### 2.1 FR-8.1 自绘标题栏（`--chrome=modern` 时）

| # | 需求 | 判据 |
|---|---|---|
| 8.1.1 | 窗口**没有系统标题栏**；三行 chrome 全部在客户区内 | `GetClientRect` = 窗口可见矩形；截图无系统 caption |
| 8.1.2 | 标题行**空白处**拖动 = 移动窗口；双击 = 最大化/还原 | `WM_NCHITTEST` 对空白返回 `HTCAPTION`（交给 `DefWindowProcW` 的移动循环，**不自己写拖动**） |
| 8.1.3 | 拖到屏幕顶 / 左 / 右缘触发系统吸附 | 与 8.1.2 同一条：`HTCAPTION` 的移动循环自带 Aero Snap（探针确认，§7） |
| 8.1.4 | 窗口四边 / 四角 4 逻辑像素内可缩放 | `WM_NCHITTEST` 返回 `HTLEFT…HTBOTTOMRIGHT`；光标由 `DefWindowProcW` 给 |
| 8.1.5 | 标题行（或菜单栏）右侧点右键 = 系统菜单；`Alt+Space` 照旧 | `HTCAPTION` 上的右键系统自己处理；`Alt+Space` 走 `DefWindowProcW` |
| 8.1.6 | 最大化时 chrome **不被切掉**，且不覆盖任务栏 | 客户区 = 监视器工作区；由 `WM_NCCALCSIZE` 的配方保证（§4.5 两套候选） |
| 8.1.7 | 标题行不画「ProjectDocs — 路径」文字（标签占了那一行）；**操作系统标题仍然设置** | `SetWindowTextW` 路径不变（任务栏 / Alt+Tab 要它）；`title_dirty_shown` 的「只在跨变化时调」纪律不变 |
| 8.1.8 | 完整路径搬到**工具栏右端路径条**（`DT_PATH_ELLIPSIS`，保留末尾文件名） | 200% DPI / 1024 px 宽时可见且不挤压左侧按钮（按钮区有硬上限） |

> **为什么路径条放工具栏而不是丢掉**：丢掉是可用性回退（今天标题栏给的是全路径），
> 塞进标签 tooltip 需要 tooltip 机制（非目标），放状态栏会和现有七段抢宽度。
> 工具栏右端本来就是空的，`DT_PATH_ELLIPSIS` 一次调用、零测量。

### 2.2 FR-8.2 窗口控件

| # | 需求 | 判据 |
|---|---|---|
| 8.2.1 | 三个按钮：最小化 / 最大化-还原 / 关闭；各 46×30 逻辑像素，贴右缘 | 命中矩形由 `ChromeRects` 给（唯一来源） |
| 8.2.2 | hover 变色；关闭按钮 hover = **固定红色**（`#C42B1C`），不随主题 | 像素测试逐主题断言（红在那 5 套里都是同一个值） |
| 8.2.3 | 点击 = `ShowWindow(SW_MINIMIZE / SW_MAXIMIZE|SW_RESTORE)` / `WM_CLOSE` | 关闭走**已有的** `RequestClose` 邮箱与关窗面板，不新开一条退出路径 |
| 8.2.4 | 双击窗口控件**不**触发最大化 | 控件区返回 `HTCLIENT`，不是 `HTCAPTION` |
| 8.2.5 | 最大化时中间按钮画「还原」双矩形图标 | `IsZoomed(hwnd)` 每帧一次（不进启动路径） |

### 2.3 FR-8.3 标题栏里的多标签页

| # | 需求 | 判据 |
|---|---|---|
| 8.3.1 | **文档数 ≥ 2 才画标签槽位；只有 1 个文档时不画**（保留 `refresh_tabs` 的既有判据） | `tabbar::layout_in` 在 `n == 1` 时返回空 `slots`；`--chrome=classic` 与 `modern` 同规则 |
| 8.3.2 | 等宽 88–200 逻辑像素、间隙 2、左侧边距 8 | `tabbar::layout_in` 单测（等宽/不重叠/半开区间） |
| 8.3.3 | 标签高 24、上边距 3；活动标签底 = `tab_active_bg`，与正文不连（它下面是菜单栏） | 像素测试 |
| 8.3.4 | 左侧固定 10 px 脏标记格（`●`），**与右侧关闭格互不影响文字起点** | 与 `TAB_DIRTY_SLOT` 同一条纪律 |
| 8.3.5 | 右侧 16 px 关闭格：**活动标签或鼠标悬停**时显示，其余时刻留给文件名 | 显示与否不改变标签宽度（固定格） |
| 8.3.6 | 点击标签 = 切换（走既有 `activate_document`）；点击关闭格 = 关标签（走既有 `close_tab_now` 的未保存确认链） | 键盘与鼠标同一条路径 |
| 8.3.7 | **中键单击**标签 = 关闭它 | `WM_MBUTTONDOWN` 是新分支 |
| 8.3.8 | 双击标签 = 什么都不做（不关、不最大化） | 控件区不是 `HTCAPTION` |
| 8.3.9 | 标签右键 = 上下文菜单（§2.7.6） | 与菜单栏同一个弹出层实现 |
| 8.3.10 | **活动标签必在可见窗口内**；`Ctrl+Tab` 切到被挤掉的标签时，标签区自动平移 | `layout_in` 返回 `first`，断言三种窗口宽度下 active 都在 `[first, first+count)` |
| 8.3.11 | 溢出时最后一个槽位右侧出现 `▾` 按钮（20 宽），点击打开**标签列表** | 列表项 = 文件名 + 脏标记；点一项 = 切过去 |
| 8.3.12 | `Ctrl+1`…`Ctrl+8` = 第 N 个标签，`Ctrl+9` = 最后一个 | 新 `ScrollOp::ActivateTab(usize)` |
| 8.3.13 | 关闭失败（打开失败的缓冲）标签上写「（打不开）」，与今天一致 | 既有 `refresh_tabs` 的行为原样保留 |
| 8.3.14 | **拖拽排序**（FR-8.12）：按下标签拖动超过 4 px 进入排序；落点画 2 px 竖线；`Esc` 或拖出标题行 = 取消；**不撕离窗口** | 见 §2.12 |

### 2.3.1 FR-8.3a 单文档时的标题行（`--chrome=modern`）

| # | 需求 | 判据 |
|---|---|---|
| 8.3a.1 | 只有一个文档时**不画标签槽位**（无等宽分配、无活动/非活动对比、无溢出钮） | `layout_in` 返回 `slots: []`、`first: 0`、`overflow: false` |
| 8.3a.2 | 标题行改为画**一个活动的标题单元**：脏标记格 + 文件名（`DT_END_ELLIPSIS`）+ 关闭格，左缘与多文档时的第一个标签**同 x** | 像素测试：单文档 / 多文档各画一帧，两个文件名墨迹的左缘 x 相差 ≤ 1 px |
| 8.3a.3 | 关闭格位置与多文档时活动标签的关闭格**同 x**（靠左算，不靠右） | 同一条像素测试的第二断言 |
| 8.3a.4 | 这一段**复用** `draw_tab_strip` 的标签绘制代码，不新增第二条绘制路径 | 代码审查；`draw_frame` 里只有一处调标签绘制 |
| 8.3a.5 | 单文档时 `Ctrl+1` / `Ctrl+9` / `Ctrl+Tab` 仍然吞键无动作 | 与 `Documents::cycle` 在单缓冲返回 `false` 同一条既有判据 |
| 8.3a.6 | 单文档时**没有**标签右键菜单、没有溢出钮 | 命中表（§4.8）里 `Tab{..}` / `Overflow` 在单文档下不可达 |
| 8.3a.7 | 单文档 → 多文档（打开第二个文件）：标题**不跳**；多文档 → 单文档（关到只剩一个）：标题**也不跳** | 一条测试：`n=1 → 2 → 1` 三次的 `title_text_left` 相同 |

> **为什么不做成「一个标签也画槽位」**：那会让单文档时看到一条 88–200 px 的标签框，
> 其余空间是空的 chrome 底 —— 视觉上像是「有个标签坏了」。用户拍板选的是这一条：
> 单文档 = 标题文字，多文档 = 标签。

### 2.3.2 标签数量边界

| 文档数 | 标题行长什么样 |
|---|---|
| 0 | 不可能（`Documents` 的 I1：容器永不为空） |
| **1** | 活动标题单元铺满可用区（§2.3.1） |
| 2 … 放得下 | 等宽标签槽位（88–200），无溢出钮 |
| 放不下 | 等宽槽位 + 右端 `▾` 溢出钮；活动标签必可见（8.3.10） |

### 2.4 FR-8.4 菜单栏

| # | 需求 | 判据 |
|---|---|---|
| 8.4.1 | 六个顶级菜单：`文件(F) 编辑(E) 选择(S) 搜索(N) 查看(V) 转到(G)`，一字排开 | 布局纯函数单测 |
| 8.4.2 | **自绘**（不是 `SetMenu` / `CreatePopupMenu`），零新窗口类、零子窗口控件 | 与 `close.rs` 的模态选择同一条纪律 |
| 8.4.3 | 单击展开；展开中悬停其它顶级项 = 直接切过去（定义在 `menu::Cursor` 的状态机里） | 状态机单测（§4.6 的转移表） |
| 8.4.4 | 菜单项支持四种视觉：普通 / 勾选（`✓`）/ 禁用（灰）/ 分隔线 | 像素测试覆盖四种 |
| 8.4.5 | 每项右侧显示加速键文字；**文字来自 `commands` 表的同一份定义** | 见 8.7.1 的交叉断言 |
| 8.4.6 | 可用态与勾选态**实时**（如 dirty 才有「保存」可用），但**在打开那一刻冻结** | 打开期间运行中的搜索完成、dirty 变化都不改当前弹出的菜单（避免项在光标下跳动） |
| 8.4.7 | 弹出层不得超出客户区：右缘内收、下缘上翻 | 纯几何单测（三种窗口尺寸） |
| 8.4.8 | 弹出层高度 ≤ 客户区高度（六张菜单里最长的一张 ≤ 12 项 → 12×24 + 分隔线 < 400） | 单测断言；超出时本阶段**不做滚动菜单**（见 §6） |
| 8.4.9 | 打开菜单**不改变文档、不取消任何后台任务** | `Document` 读字节数 = 0（NFR-8.5） |

### 2.5 FR-8.5 菜单命令表（定稿）

> 每一行的「可用」与「勾选」都是 `CommandContext` 的纯函数（§4.7）。
> 加速键列就是对用户显示的字符串；它**同时**是 `key_ops` 交叉断言的输入。

**文件(F)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 保存 | `Save` | `Ctrl+S` | 有文档 |
| 另存为… | `SaveAs` | `Ctrl+Shift+S` | 有文档 |
| 重新载入 | `Reload` | `Ctrl+R` | 有文档 |
| ─── | | | |
| 关闭标签 | `CloseTab` | `Ctrl+W` | 标签数 > 1 |
| ─── | | | |
| 退出 | `Quit` | `Alt+F4` | 恒 |

> **「打开…」不在这张表里**：仓库今天没有文件打开对话框（`Ctrl+O` 从未实现，
> `savedialog` 只有 `GetSaveFileNameW`）。加它需要 `GetOpenFileNameW` + 多选 +
> 「同一个文件已经开着就切过去」的去重策略，是独立的一批（§6 与 §8）。

**编辑(E)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 撤销 | `Undo` | `Ctrl+Z` | `undo_depth > 0` |
| 重做 | `Redo` | `Ctrl+Y` | `redo_depth > 0` |
| ─── | | | |
| 剪切 | `Cut` | `Ctrl+X` | 有选区 |
| 复制 | `Copy` | `Ctrl+C` | 有选区 |
| 粘贴 | `Paste` | `Ctrl+V` | 有文档 |
| ─── | | | |
| 全选 | `SelectAll` | `Ctrl+A` | 有文档 |
| ─── | | | |
| 查找 | `Find` | `Ctrl+F` | 有文档 |
| 替换 | `Replace` | `Ctrl+H` | 有文档 |

**选择(S)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 加下一处匹配 | `AddNextOccurrence` | `Ctrl+D` | 有文档 |
| 跳过一处 | `SkipOccurrence` | `Ctrl+Shift+D` | 有多于一处匹配 |
| 选中所有出现 | `SelectAllOccurrences` | `Ctrl+Shift+L` | 有文档 |
| ─── | | | |
| 向上加光标 | `AddCursorUp` | `Ctrl+Alt+↑` | 有文档 |
| 向下加光标 | `AddCursorDown` | `Ctrl+Alt+↓` | 有文档 |
| 收起额外光标 | `CollapseCursors` | `Esc` | 光标数 > 1 |

**搜索(N)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 查找 | `Find` | `Ctrl+F` | 有文档 |
| 替换 | `Replace` | `Ctrl+H` | 有文档 |
| ─── | | | |
| 下一处 | `FindNext` | `F3` | 有搜索 |
| 上一处 | `FindPrev` | `Shift+F3` | 有搜索 |
| ─── | | | |
| 仅在选区搜索 | `ToggleRange` | `Alt+R` | 有文档（勾选） |
| 正则表达式 | `ToggleRegex` | `Alt+E` | 有文档（勾选） |
| 区分大小写 | `ToggleCase` | `Alt+C` | 有文档（勾选） |
| 全词匹配 | `ToggleWord` | `Alt+W` | 有文档（勾选） |
| ─── | | | |
| 在项目中搜索 | `ProjectSearch` | `Ctrl+Shift+F` | 有工作区 |

**查看(V)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 文件树 | `ToggleSidebar` | `Ctrl+B` | 恒（勾选） |
| 大纲 | `ToggleOutline` | `Ctrl+Shift+O` | Markdown（勾选） |
| Markdown 预览 | `TogglePreview` | `Ctrl+Shift+V` | Markdown（勾选） |
| ─── | | | |
| 自动换行 | `ToggleWrap` | `Alt+Z` | 有文档（勾选） |
| ─── | | | |
| 循环主题 | `NextTheme` | `F6` | 恒 |

**转到(G)**

| 项 | 命令 | 加速键 | 可用 |
|---|---|---|---|
| 转到行… | `GotoLine` | `Ctrl+G` | 有文档 |
| 快速打开… | `QuickOpen` | `Ctrl+P` | 有工作区 |
| ─── | | | |
| 下一个标签 | `NextTab` | `Ctrl+Tab` | 标签数 > 1 |
| 上一个标签 | `PrevTab` | `Ctrl+Shift+Tab` | 标签数 > 1 |
| ─── | | | |
| 文档开头 | `DocStart` | `Ctrl+Home` | 有文档 |
| 文档末尾 | `DocEnd` | `Ctrl+End` | 有文档 |

> **菜单里没有「帮助」**。原因是仓库今天**没有任何 about / 只读文档标签的通道** ——
> 加一个「关于」要新开一条「没有文件的缓冲」路径（`Documents` 的 I1 假设每个缓冲
> 都对应磁盘上的一个路径）。它不是 chrome 的活，列在 §6。

### 2.6 FR-8.6 工具栏

| # | 需求 | 判据 |
|---|---|---|
| 8.6.1 | 八个按钮，按组分隔：`保存 │ 撤销 重做 │ 文件树 换行 预览 │ 查找 项目搜索` | 表在 `toolbar::BUTTONS`，一项一个 `Command` |
| 8.6.2 | 每个按钮 = 16×16 **几何自绘图标** + 中文标签；宽度是常量（不测量） | 与 `TAB_DIRTY_SLOT` 同一条理由；像素测试断言图标矩形里有墨迹 |
| 8.6.3 | 三种视觉状态：普通 / hover（底变亮）/ 按下（底再深一档）；禁用=图标与文字都灰 | 像素测试 |
| 8.6.4 | 开关类按钮（文件树 / 换行 / 预览）显示「按下」态 = 当前已开 | 与菜单的勾选态**读同一个 `CommandContext` 字段** |
| 8.6.5 | 点击 = 与菜单项**完全同一个** `Command::ops()` 派发路径 | 一处派发（§4.7） |
| 8.6.6 | 右端路径条：当前文档完整路径，`DT_PATH_ELLIPSIS`，`chrome_fg_disabled` 色 | 无文档时留空 |
| 8.6.7 | 按钮区可用宽度不足时**先挤掉路径条**；再窄时**保持图标 + 文字不缩写**，改为减少按钮数（从右端整组让出，不切半个按钮） | 三种宽度单测；不允许按钮互相重叠，也不允许出现「只剩图标」的按钮（那是另一种视觉） |
| 8.6.8 | **文字标签始终显示**（不成「只有图标」的形态）—— 拍板：无 tooltip，纯图标不可发现 | 一条断言：任何宽度下画出的每个按钮都有文字矩形（`label_w > 0`） |

### 2.7 FR-8.7 覆盖层（弹出菜单 / 标签列表 / 标签右键菜单）

| # | 需求 | 判据 |
|---|---|---|
| 8.7.1 | 三层共用同一个 `menu::Popup` 数据类型与同一个绘制函数 | 结构上不可能出现「菜单栏的弹出层」与「标签右键」两套视觉 |
| 8.7.2 | 覆盖层**最后画**（在正文、状态栏、浮层之后），背景是实色（GDI 无 alpha） | 绘制次序表（§4.10）；像素测试断言覆盖层盖住了下面那一块 |
| 8.7.3 | 覆盖层边界：底色 + 1 px `menu_popup_edge` 描边 | 像素测试 |
| 8.7.4 | 点覆盖层之外 = 关闭，并**吞掉**这次点击（不移动光标） | 命中路由表（§4.8） |
| 8.7.5 | 覆盖层开着时滚轮被吞（不滚正文） | `WM_MOUSEWHEEL` 新分支 |
| 8.7.6 | 标签右键菜单三项：`关闭` / `复制文件名` / `复制完整路径` | 后两项 = 新命令，只写剪贴板，不改文档 |
| 8.7.7 | 标签列表（溢出）不是命令菜单：它是「切到第 N 个标签」的列表，项 = 文件名 + `●` | 与 `Popup` 共用布局与绘制，但项类型不同（`PopupItem::Tab(i)`） |

### 2.8 FR-8.8 主题色（新增字段）

新增 **8** 个字段（`UiColours`，5 套主题各一份）：

| 字段 | 用途 | 5 套里的取值纪律 |
|---|---|---|
| `chrome_bg` | 菜单栏 / 工具栏底色 | `= tabbar_bg`（与 `tree_bg == tabbar_bg` 同一个设计意图），有对拍测试 |
| `chrome_fg` | 菜单栏 / 工具栏文字 | 与 `fg` 同一档（它读的是命令名） |
| `chrome_fg_disabled` | 禁用项 / 路径条 | 各主题的 `gutter_fg` 一档（淡） |
| `chrome_hover_bg` | 菜单项 / 工具按钮 hover | 比 `chrome_bg` 亮（深色主题）或深（浅色主题）一档 |
| `chrome_active_bg` | 按下的工具按钮 / 已打开的顶级菜单 | 比 hover 再深/再亮一档 |
| `menu_popup_bg` | 弹出层底 | 与 `chrome_bg` 同族，可略亮；**必须与 `chrome_bg` 可区分**（否则看不出浮层） |
| `menu_popup_edge` | 弹出层 1 px 描边 | 与 `selection_bg` 同族（它是「有边界的东西」） |
| `window_close_hover_bg` | 关闭按钮 hover | **5 套都是 `#C42B1C`**（Windows 约定，不随主题），并有测试钉住这个相等 |

标签自身的颜色**不新增**：`tabbar_bg` / `tab_active_bg` / `tab_active_fg` / `tab_fg` /
`tab_dirty_fg` 全部复用（含义一致）。标签关闭格的 `×` 用 `tab_fg`，hover 时用
`tab_active_fg`。

> 为什么不给「chrome 关闭按钮 hover 文字色」单独一个字段：hover 底是深红，
> 前景固定用 `#FFFFFF`，写进绘制函数的一行常量即可 —— 加字段会让 5 套主题多出
> 一个「其实永远相同」的值，那正是 `prompt_edge` 之后要避免的模式。

### 2.9 FR-8.9 焦点与键盘（**优先级表就是契约**）

新增一个 `chrome::Focus`：

```rust
pub enum Focus {
    Document,          // 今天的行为
    MenuBar,           // 菜单栏获得焦点、还没有展开（Alt / F10 之后）
    MenuPopup(usize),  // 第 i 个顶级菜单展开着
    TabMenu(usize),    // 第 i 个标签的右键菜单
    Overflow,          // 标签溢出列表
}
```

`Focus::Document` 之外的四种统称「菜单层」：它们**共用** `popup` 的键位与命中规则。

**拦截顺序（照抄 `key_ops` 的真实顺序，并指出菜单层插在哪两行之间）**

| 序 | 层（源码行） | 吞掉什么 | 菜单层要不要让位 |
|---|---|---|---|
| 1 | `Ctrl+G` 输入条（7702） | 除 `Return`/`Esc`/`Backspace` 外全部 | **让位**（它先 return，菜单层根本收不到键） |
| 2 | `Ctrl+Shift+F/O/V`（7734/7748/7764） | 不吞：三个「侧栏 / 预览」开关直接返回动作 | 不冲突（它们是 `Ctrl+Shift`，助记是裸 `Alt`）；但菜单层**还收不到**它们 —— 这三个在 `key_ops` 里更早返回，所以**菜单开着时按 `Ctrl+Shift+F` 仍会开结果列表**。这是既有行为，本阶段不改，如实记在 §6 |
| 3 | 预览/大纲的 `Esc`、`Shift+Alt+1/0`（7773–7800） | 只在自己开着时 | 让位 |
| 4 | 结果列表（7804） | `Esc`/`Enter`/`↑↓`/`PgUp/PgDn` | 让位 |
| 5 | 关窗确认面板（7816） | 除 `S`/`N`/`Esc` 外全部 | **让位（最高优先）** |
| 6 | 搜索条（7844） | 除自己的键位表外全部 | **让位**（`Alt+E` 在这里是正则，见下） |
| 7 | 快速打开（7895） | 除自己的键位表外全部 | 让位 |
| 8 | **← 菜单层插在这里**（本轮新增，在 7920 的 `F6` 之前） | 除自己的导航键外全部 | — |
| 9 | `F6`（7920） | — | （菜单层在它之前，所以菜单开着时 `F6` 被吞） |
| 10 | 正文（7924+） | — | — |

**为什么菜单层插在第 8 位而不是第 1 位**：

- 它比**所有**模式拦截都低：那六层各自代表「用户正在回答一个问题」（行号 / 搜索词 /
  文件名 / 要不要保存），菜单不能抢。
- 它比 `F6` 与正文**都高**：菜单展开时 `F6` 会被吞掉（否则会「菜单还开着、主题变了」
  这种两个状态同时在动的画面），`↑↓` 也不会移动光标。
- 它与 `Ctrl+Shift+F/O/V`（第 2 位）**不冲突**：那三个是 `Ctrl+Shift`，而助记是裸 `Alt`。

**菜单层的键位**

| 键 | 行为 |
|---|---|
| `Alt`（单独按下并释放，无其它键） | `Document → MenuBar`；再按一次回到 `Document` |
| `F10` | 同上（Windows 惯例） |
| `Alt+F/E/S/N/V/G` | `Document → MenuPopup(i)`（助记见 §2.4） |
| `←` / `→` | `MenuBar`：移动选中项；`MenuPopup(i)`：切到相邻顶级菜单 |
| `↓` / `↑` | `MenuBar`：展开当前项；`MenuPopup`：移动高亮（跳过分隔线与禁用项） |
| `Enter` | 执行高亮项，`→ Document` |
| `Esc` | `MenuPopup → MenuBar`；`MenuBar → Document` |
| 首字母 / 助记字母 | 在 `MenuPopup` 里跳到匹配项（唯一匹配时直接执行，Windows 行为） |
| `Alt+F4` / `Alt+Space` / `Alt+Tab` | **不吞**，原样交回 `DefWindowProcW`（系统动作） |
| 其它任何键 | **吞掉**（不落进正文） |

**菜单层的实现形状（一处判据）**

`key_ops` 是纯函数且签名固定为 `(vk, ctrl, shift, alt, prompt_open)`。菜单层**不**塞进它的
七个工厂函数里（那会让签名变成 8 个参数、且与它的「纯」性质冲突：它看不到 `Focus`）。
做法是：

```text
handle_key（窗口过程）
   │  ① 收集 vk / ctrl / shift / alt
   │  ② 若 chrome 层开着：先问 menu::key(focus, vk, ctrl, shift, alt) → MenuKey
   │        Swallow / Action(..) / PassThrough
   │  ③ PassThrough 时才走既有的 key_ops → post_request
   ▼
```

`menu::key` 是**另一个纯函数**（同样是 `cargo test` 能直接调的），于是
「菜单开着时哪些键被吞」有它自己的单测，`key_ops` 一行不用改。
这是本阶段**唯一**被允许的「第二条键盘路径」，理由写在 `menu` 模块文档里：
菜单层是**状态**（`Focus`）的函数，而 `key_ops` 刻意不接收状态（它的 7 个工厂函数
是 `TabChannel` 那一类「当前哪个面板开着」的布尔）。混进去会让 `key_ops` 变成 15 个参数。

**与既有 `Alt` 组合的冲突（必须写下来，否则一定有人当成 bug）**

既有 7 个 `Alt` 组合：`Alt+C/W/E/R/P`（搜索条内）、`Alt+Z`（换行）、`Alt+Enter`（全部替换）。
`Alt+E` 同时是「编辑菜单」的助记。判据：**`Alt+F/E/S/N/V/G` 只在没有更早的层吃掉它时
才展开菜单**。于是：

| 场景 | `Alt+E` 的实际结果 |
|---|---|
| 正文模式 | 展开「编辑」 |
| 搜索条开着 | **正则开关**（搜索条在第 6 位，先吃掉）；菜单不展开 |
| 输入条 / 快速打开 / 关窗面板开着 | 无（那三层吞掉一切） |

> 这条不是妥协，是「模式拦截先于全局快捷键」那条纪律的**直接推论** ——
> 它在 `key_ops` 里已经成立（§1.7 的表），本阶段只是把菜单层插进去并把它写成表。
> 备选方案（给编辑菜单换一个不冲突的助记）会让中文用户看到 `编辑(I)`，
> 与 Windows 中文软件的一致习惯相反。

### 2.10 FR-8.10 开关、回退与探针

| # | 需求 | 判据 |
|---|---|---|
| 8.10.1 | `--chrome=modern\|classic`，缺省在**批次 6 之前**是 `classic` | 参数解析单测；`--help` 有这一行 |
| 8.10.2 | `PDC_CHROME=modern\|classic` 覆盖缺省（与 `PDC_THEME` 同一形状） | 环境变量单测 |
| 8.10.3 | `classic` = **今天那条路径一行不改**（系统标题栏、标签在 body 顶部、无菜单/工具栏） | 像素测试：`chrome` 为 `None` 时走旧函数；`t1_us` 与基线同量级 |
| 8.10.4 | `--chrome-probe` 无屏幕输出一行 JSON（行高、body 行数、标签槽位、溢出、焦点、弹出层尺寸） | 见 §4.12 的字段表；`--json` 时并进主 JSON |
| 8.10.5 | `PDC_DEBUG_CHROME=1` 打一行「这一帧 chrome 画了什么」（与 `PDC_DEBUG_TABS` 同形状） | `FrameStats` 的新字段 |

### 2.11 FR-8.11 文档一致性（一批交付一部分也算没做完）

| 必须同步的文档/常量 | 为什么 |
|---|---|
| `SPEC.md` §2.8（新增 FR-8 表）与 §11 阶段六 | 需求来源 |
| README「现在能干什么」「已实现 vs 未实现」「快捷键」三处 | `conformance/tests/alignment.rs` 会对拍能力表与非实现清单，**写反就红** |
| `cli.rs` 的 `UNIMPLEMENTED_FEATURES` | 它是 `--help` 的唯一事实来源；本阶段应**减少**条目（若其中有被本阶段解掉的） |
| `theme.rs` 的 `ui_fields()`（今天 17 项）+ README 的「5×13 项 BGR 断言」 | 新增 8 个字段 → 两处都要变（20 → 28）。**会红的是 `theme.rs` 自己的单测，不是 `conformance`** —— 后者只查 `highlight::theme::ALL` 的表长 |
| `benches` 第 16 个 bin `chrome`（**§8 第 2 项待定；建议不新开**，见 §8.1） | `docs.rs` 三条测试要求「每个 bin 在 `run.ps1` 里、在 README 基准表里、在最新结果里都有」；不新开就一处都不用改 |

### 2.12 FR-8.12 标签拖拽排序

| # | 需求 | 判据 |
|---|---|---|
| 8.12.1 | 在标签上按下并移动超过 **4 逻辑像素**进入排序模式 | 小于阈值 = 普通点击（不重排） |
| 8.12.2 | 落点指示：在目标槽位左缘画 2 px 竖线（`selection_bg` 色），不移动标签本身 | 像素测试（合成帧） |
| 8.12.3 | 释放 = 重排（`Documents::move_buffer(from, to)`），`active` 跟随被拖的那一个 | 容器单测：重排后每个缓冲的内容指纹不变、`active` 仍是同一个文件 |
| 8.12.4 | `Esc` / 拖出标题行 / 窗口失焦 = 取消，不重排 | 状态机单测 |
| 8.12.5 | **不撕离窗口**（拖到窗口外不新建窗口） | 明确非目标（§6） |
| 8.12.6 | 拖动期间不画 hover、不显示关闭格 | 状态互斥 |

> **为什么拖拽排序放在本阶段而不是以后**：标题行里的标签如果「按下拖动什么都不发生」，
> 用户的第一反应是「程序卡了」。要么支持排序，要么把它做成 `HTCAPTION`（拖窗口）——
> 后者在标签上拖动会移动整个窗口，比不动更奇怪。所以它是**本阶段的收尾项**，
> 而不是可选项。它也是唯一动 `Documents` 的条目，必须单独一批。

---

## 3. 非功能需求（NFR-8）

| # | 需求 | 判据 / 预算 | 现状基线 |
|---|---|---|---|
| 8.1 | **T1（`main` → 首帧提交）不回归** | p50 ≤ 60 ms；`t1_us_min` 相对批次 0 基线 **≤ +2 ms** | 阶段四 47–68 ms（p50），min 35.7–38.8 ms |
| 8.2 | **T3（→ 可输入）不回归** | ≤ 120 ms | 47–68 ms |
| 8.3 | 滚动帧不回归 | p50 ≤ 8 ms；相对 `scroll` 基准 **≤ +20 µs** | 123 µs；每帧 131,072 B |
| 8.4 | **滚动只失效正文一条矩形** | `invalidate` 发出的矩形数 = 1，且它 = `ChromeRects::body` | 今天 = 1（`body` 那条） |
| 8.5 | 切标签只失效 **标题行 + body** | dirty 掩码 = `{title, body}`；菜单栏/工具栏**不重画** | 今天 = `whole_window`（切标签整窗刷） |
| 8.6 | 打开/关闭菜单**不读文档字节** | 期间 `Document` 读字节数 = 0 | — |
| 8.7 | 鼠标移动（hover）≤ 5 µs | `WM_MOUSEMOVE` 里只有几次比较 + 一次 `Arc` 克隆 | 今天 `WM_MOUSEMOVE` 只在左键按下时投邮箱 |
| 8.8 | 200% DPI 默认窗口正文 ≥ **8 行** | `--chrome-probe` 的 `body_rows` | — |
| 8.9 | 零新第三方依赖 | `Cargo.toml` 不变（`windows` 只加 feature：`Win32_Graphics_Dwm` 若平台层还没有） | 现状：`platform` 已在用 `DwmFlush` |
| 8.10 | chrome 逻辑层零 Win32 | `chrome.rs` / `menu.rs` / `toolbar.rs` / `tabbar.rs` **不 use `windows`** | 与 `tabbar` / `filetree` / `results` 同一条纪律 |
| 8.11 | 无新窗口类、无子窗口控件、无嵌套消息循环 | 代码审查 + 只读 grep（`RegisterClassW` 只有一处） | 与 `close.rs` 的决策一致 |
| 8.12 | 所有几何只有一个来源 | 绘制、命中、失效、IME、`page_rows` 全部读 `ChromeRects` | 今天 `caret_rect` 是同一条纪律的既有先例 |

---

## 4. 实际设计

### 4.1 模块划分（新增 4 个、改 6 个）

| 模块 | 新/改 | 职责 | 依赖 |
|---|---|---|---|
| `shell/src/chrome.rs` | **新** | 三条 chrome 带 + body + status 的几何；焦点枚举；`ChromeHit` 路由（纯函数） | 零 Win32 |
| `shell/src/menu.rs` | **新** | 顶级菜单与弹出层的模型、布局、命中、**状态机**（`Cursor`） | 零 Win32 |
| `shell/src/commands.rs` | **新** | `Command` 枚举 + 元数据表（标签/加速键/可用/勾选）+ `ops()` + `CommandContext` | `app`（`ScrollOp`） |
| `shell/src/toolbar.rs` | **新** | 按钮表、布局、hover/按下判定 | 零 Win32 |
| `shell/src/tabbar.rs` | 改 | 迁到标题行：`layout_in(region, …)`、溢出窗口、关闭格、hover、拖拽状态 | 零 Win32 |
| `shell/src/dirty.rs` | 改 | 三个开关 → 六个开关；`rects()` 纯函数 | 零 Win32 |
| `shell/src/view.rs` | 改 | `Frame` 新字段、`draw_title_row` / `draw_menu_bar` / `draw_toolbar` / `draw_popup`；正文从 `body.top` 起 | `chrome` / `menu` / `toolbar` |
| `shell/src/app.rs` | 改 | 新消息分支（§4.5）、`paint`/`invalidate`/命中/IME/`page_rows` 接线、菜单层邮箱 | 全部 |
| `shell/src/theme.rs` | 改 | 8 个新字段 × 5 套 | — |
| `platform/src/win32.rs` | 改 | 窗口样式、`NCCALCSIZE` 配方所需的度量（`frame_metrics`）、`DwmExtendFrameIntoClientArea`（若采用候选 B） | `windows` |

**依赖方向不变**：`platform ← shell`，chrome 的各模块都是 shell 内部的纯逻辑叶子，
不反向依赖 `view`（与 `tabbar` 今天「复制一份 `scale_px` 也不 use `view`」同一条理由）。

### 4.2 `chrome.rs`：唯一几何

```rust
pub const TITLE_H: i32 = 30;
pub const MENU_H: i32 = 24;
pub const TOOLBAR_H: i32 = 30;
pub const RESIZE_BAND: i32 = 4;
pub const WINDOW_BUTTON_W: i32 = 46;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
impl Rect { pub fn width(&self) -> i32; pub fn height(&self) -> i32; pub fn contains(&self, x: i32, y: i32) -> bool; }

/// 一帧的十条矩形。**所有** chrome 消费者只读这个值。
pub struct ChromeRects {
    pub title: Rect,          // 整行（含窗口按钮）
    pub tabs: Rect,           // 标签可用区（title 内，扣左缘/溢出钮/窗口按钮）
    pub window_buttons: [Rect; 3], // min / max / close
    pub overflow: Option<Rect>,    // 有溢出时才有
    pub menu: Rect,           // 整行
    pub toolbar: Rect,        // 整行
    pub path_chip: Rect,      // 工具栏右端
    pub body: Rect,
    pub status: Rect,
    pub top: i32,             // = 三行 height 之和（= body.top）
}

pub fn layout(client_w: i32, client_h: i32, scale: f32, rows: ChromeRows) -> ChromeRects;
```

`ChromeRows { title: bool, menu: bool, toolbar: bool }`：三条带各自可关。
批次 1 只有 `title: true`，批次 3 打开 `menu`，批次 4 打开 `toolbar`。
**几何一次算到位**，批次 3/4 只翻转布尔，不改公式 —— 这样后面两批不可能去动批次 1 的算术。

**窗口按钮**：`close.right = client_w`，往左依次 46 一个；
**溢出钮**：紧贴 `window_buttons[0].left` 往左 20，仅当 `overflow.is_some()`；
**标签区**：`left = 8`，`right = 溢出钮或窗口按钮的左缘 − 8`。
**body**：`top = 三行之和`，`bottom = client_h − status_h`，`left/right` 由现有的
`Frame::left_edge` / `content_right`（侧栏与预览）在绘制层再切 —— 那两者**不在** `ChromeRects` 里，
因为它们是「body 内部的分栏」，而 chrome 是「body 之外的行」。这条边界要写进模块文档。

`scale_px` 与 `tabbar` / `view` 各自复制一份的老问题：本阶段新增 `chrome::scale_px`，
并在模块文档里写明「三个副本是刻意的（见 `tabbar::scale_px` 的理由），
不准把它们合并成一个新依赖」。**这一条我不打算改** —— 合并会把零 Win32 的模块
拖到依赖 `view` 的位置上。

### 4.3 坐标收口：`page_rows`、IME、顶部通道、浮层

| 消费方 | 今天 | 本阶段 |
|---|---|---|
| `WM_SIZE` 的 `page_rows` | `rows_for_height(h − status_h)`（**没扣 chrome**） | `rows_for_height(rects.body.height())` |
| IME 合成串 / 候选框 | `caret_px.1 + stats.tab_bar_height` | `caret_px.1 + rects.body.top` |
| 顶部通道（关窗面板/备份/输入条/搜索条） | 画在**客户区** `y = 0` | 画在 `rects.body.top`（`Frame::prompt` 的 y 由绘制层用 `body.top` 偏移） |
| 快速打开浮层 | 贴着客户区顶部 | 贴着 `body.top` |
| 正文行 | `text_top = top_pad + tab_h` | `text_top = rects.body.top + top_pad` |
| 侧栏 / 结果 / 大纲 / 预览 | 全高从 `y = 0` 起 | 从 `rects.body.top` 起（它们今天从 0 起，会盖住 chrome —— 必须改） |

**这一节是本阶段最容易漏的地方**：侧栏与预览现在从 `y = 0` 铺到状态栏，
加了 chrome 之后它们必须**从 body.top 起**，否则文件树的标题条会盖住菜单栏。
每一行都要有对应的像素测试（§4.11 第 7 组）。

**并且这修掉一条旧债**：`page_rows` 不再多排一行（`view.rs:1642`–1644 的注释可以删掉，
换成「page_rows 由 body 高算，chrome 不占行预算」）。

### 4.4 脏区域：三个开关 → 六个

```rust
pub struct DirtyRegion {
    pub chrome_title: bool,
    pub chrome_menu: bool,
    pub chrome_toolbar: bool,
    pub body: bool,
    pub status_bar: bool,
    pub whole_window: bool,
}
```

构造器（**只有这些**，`merge` 照旧）：

| 动作 | 掩码 | 为什么 |
|---|---|---|
| 滚动 / 跳转 / 编辑 | `body_only()` | 既有口径，一个矩形 |
| 状态栏文字变了 | `status_only()` | 既有口径 |
| 切标签 / 关标签 / 标签重排 | `title_and_body()` | 标签在标题行、正文换成另一个文件 |
| 菜单打开/关闭/高亮移动 | `menu_only()`（+ 若弹出层跨到 body，则 `body_and_menu()`） | 菜单栏那一行 + 弹出层覆盖的矩形 |
| 工具按钮按下 / 开关态变化 | `toolbar_only()` + 可能 `body`（换行/侧栏会让 body 重排） | 见下 |
| 主题切换（`F6`） | `whole()` | 既有行为 |
| 窗口尺寸变化 / 首帧 | `whole()` | 既有行为 |

`invalidate()` 改成按枚举顺序生成矩形，**最多 6 个**；`dirty.rs` 新增纯函数

```rust
pub fn rects(d: DirtyRegion, r: &ChromeRects) -> ([Rect; 6], usize);
```

单测断言「一次滚动 = 1 个矩形且等于 `r.body`」「一次切标签 = 2 个矩形」——
**不需要 GDI**。`strip_count()` 保留但语义改为「脏带数」，并更新它自己的测试
（那是一条**契约变更**，在文档里写明，而不是悄悄改）。

### 4.5 窗口层：四套消息 + 一条样式配方

**样式（候选 A，推荐）**

```rust
WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
```

- 去掉 `WS_CAPTION`（否则系统会画它自己的标题栏）。
- 保留 `WS_THICKFRAME`：DWM 的阴影与系统缩放边框都靠它（这是「不丢阴影」的关键，
  见 §7 的探针）。
- `WM_NCCALCSIZE`：
  - `wParam == FALSE` → `DefWindowProcW`（保持默认）。
  - `wParam == TRUE` → **非最大化**：把 `rgrc[0]` 设为窗口矩形（客户区 = 整窗）。
    **最大化**：把 `rgrc[0]` 按系统 frame 厚度内缩（否则 chrome 会被切掉 8 px，
    实测口径见 §7）。
  - 具体数值**由批次 0 探针钉死**（`GetSystemMetricsForDpi(SM_CXSIZEFRAME)`
    与 `SM_CXPADDEDBORDER` 的组合），本文不改写成「已知答案」。
- `WM_NCHITTEST`：**从 `ChromeRects` 算**（§4.8）；空白标题行 → `HTCAPTION`；
  菜单栏 / 工具栏空白 → `HTCLIENT` + 吞掉；四周 4 px → `HT*` 缩放码；
  最大化时四周带宽 = 0。
- `WM_GETMINMAXINFO`：最小客户区 **360×200 逻辑像素**（今天没有最小值，
  可以被拖到 0×0；chrome 有固定宽度之后必须给下限）。这是**新增行为**，
  要写进 README 的变更记录。
- `WM_SYSKEYDOWN` / `WM_SYSCHAR`：
  - 记 `Alt` 按下；`Alt+F4` / `Alt+Space` / `Alt+Tab` **必须原样交回** `DefWindowProcW`。
  - 其余 `Alt+<字母>` → `post_request(ScrollOp::MenuMnemonic(ch))`；
    对应 `WM_SYSCHAR` 返回 0（否则系统会响一声）。
- `WM_MOUSEMOVE`：算 hover（`chrome::hover(rects, layouts, x, y) -> Hover`），
  **只在目标变化时**投一个 `ScrollOp::ChromeHover(..)`；首次进入时
  `TrackMouseEvent(TME_LEAVE)`。
- `WM_MOUSELEAVE`：清 hover + 重画受影响的那条带。
- `WM_MBUTTONDOWN`：中键关标签。
- `WM_ACTIVATE(WA_INACTIVE)`：菜单层收起（否则 Alt+Tab 回来会看到一个旧弹出层）+ 重画。
- `WM_DPICHANGED`：**今天没有这个分支**。本阶段只补「按新 scale 重算 `page_rows`
  并整窗重画」这一半（chrome 高度取自每帧的 `dpi_scale`，自动跟随）；
  「按建议矩形 `SetWindowPos`」也一起做（否则缩放后窗口尺寸不对）。
  这条要**如实写进 RESULT**：它是本阶段顺带补的一个既有缺口，不是 chrome 需求。

**候选 B（若候选 A 丢阴影）**：保留 `WS_OVERLAPPEDWINDOW` 但把 caption 高度算进客户区，
`DwmExtendFrameIntoClientArea(1,1,1,1)` 让阴影留在窗口外。代价是
`NCCALCSIZE` 的算术要同时对上 frame 与 padding。**由探针决定，不在这里选。**

### 4.6 `menu.rs`：状态机

```rust
pub enum Focus { Document, MenuBar, Popup(usize), TabMenu(usize), Overflow }

pub struct MenuState {
    pub focus: Focus,
    pub highlighted: usize,     // 当前展开菜单里的高亮项（跳过分隔线/禁用）
    pub bar_selected: usize,    // MenuBar 档下选中的顶级项
    pub freeze: Option<CommandContext>, // 打开那一刻的冻结快照
}
```

**转移表（这张表就是实现）**

| 当前 | 事件 | 下一状态 | 副作用 |
|---|---|---|---|
| `Document` | `Alt` / `F10` | `MenuBar` | 冻结 `CommandContext`；`menu_only` 重画 |
| `Document` | `Alt+<助记>` | `Popup(i)` | 冻结；测宽（一次 `GetDC`）；重画菜单栏 + 弹出层 |
| `MenuBar` | `Alt` / `F10` / `Esc` | `Document` | 解冻；重画菜单栏 |
| `MenuBar` | `←` / `→` | `MenuBar` | `bar_selected` 移动 |
| `MenuBar` | `↓` / `Enter` / 点击 | `Popup(bar_selected)` | 测宽 |
| `MenuBar` | 点击其它顶级项 | `Popup(i)` | 同上 |
| `MenuBar` | 鼠标移出菜单栏 | `Document` | **不**（避免误关）：只有 `Esc`/`Alt`/失焦/点击外部才关。移出只清 hover |
| `Popup(i)` | `←` / `→` | `Popup(i±1)` | 重新测宽；`highlighted = 0` |
| `Popup(i)` | `↑` / `↓` | `Popup(i)` | 高亮移动，跳过 `Separator` 与禁用项 |
| `Popup(i)` | `Enter` / 点击项 | `Document` | 执行 `Command::ops()`（**逐条**投邮箱） |
| `Popup(i)` | `Esc` | `MenuBar` | 弹出层关闭 |
| `Popup(i)` | 点击外部 | `Document` | **吞掉**那次点击 |
| 任意菜单层 | `WM_ACTIVATE(WA_INACTIVE)` | `Document` | 收起 |
| 任意菜单层 | `F10` | `Document` | — |
| 任意菜单层 | 其它键 | 不变 | 吞掉 |

- `highlighted` 永远指向一个**可用**项（禁用项可被方向键经过但不落下？→ 规则：
  **跳过**禁用项与分隔线，与 Windows 一致）。若整张菜单没有可用项，`highlighted = 0`
  且 `Enter` 无操作。
- 「冻结」只冻结**可用态与勾选态**；菜单项文字不冻结（它是静态表）。
- 执行后一律回 `Document`：菜单不是常驻模式，这与「搜索条开着时还能按 `Ctrl+Tab`」
  的取舍相反 —— 那条是为了不打断用户的输入上下文，而菜单是一条命令，执行完就结束。

### 4.7 `commands.rs`：表 + `CommandContext` + 派发

```rust
pub enum Command { Save, SaveAs, /* … §2.5 的全部 */ Tab(usize) }

pub struct CommandMeta {
    pub command: Command,
    pub label: &'static str,          // "保存"
    pub accel: &'static str,          // "Ctrl+S"（显示用）
    pub key: Option<(u16, bool, bool, bool)>, // (vk, ctrl, shift, alt) —— 交叉断言的输入
    pub in_search_only: bool,         // Alt+C/W/E/R 四个：加速键只在搜索条内产生
}

pub fn table() -> &'static [CommandMeta];
pub struct CommandContext { .. }       // 从 WindowRun 构造，纯数据
pub fn enabled(c: Command, ctx: &CommandContext) -> bool;
pub fn checked(c: Command, ctx: &CommandContext) -> bool;
impl Command { pub fn ops(self) -> Vec<ScrollOp>; }
```

**派发只有一处**：菜单点击、工具栏点击、右键菜单项、`Ctrl+1..9` 全部调用
`commands::dispatch(command)` → 逐条 `post_request`。`key_ops` **不**改成走这张表 ——
它已经在生产路径上，改写它会把「键盘」这条唯一稳定的输入通道拉进本阶段的风险里。
两者的一致性靠**断言**守（下一条）。

**四条硬断言（本阶段最有价值的那部分）**

| 断言 | 它怎么才会红 |
|---|---|
| 1. `for m in table() { m.key.map(\|k\| key_ops(k…)\_ 含 m.command.ops()[0]) }`，`in_search_only` 的四项除外 | 把某个 `accel` 写成不存在的键（如 `Ctrl+Shift+Q`）→ 表里有、`key_ops` 不给 → 红 |
| 2. 反向：`key_ops` 能产出的每个「正文模式」命令，必须在 `table()` 里有一行 | 新增一个键位却忘了加菜单项 → 红（这条防的是「用户看不出这个键存在」） |
| 3. 每条菜单项都有 `accel` 文字，且 `accel` 是 `key` 的规范字符串 | 手写加速键文字与真实键位分叉 → 红 |
| 4. `Alt+<助记>` 的字母不得与任何一个 `in_search_only` 之外的 `Alt` 组合重名 | 与 §2.9 的优先级表对拍；重名 → 红 |

> 第 2 条允许**显式的例外清单**，但例外必须是 `const MENU_LESS_KEYS: &[(&str, &str)]`
> （键 + 理由），并且由一条 conformance 测试要求 README 快捷键表里也列着它 —— 三处一致。

**断言 2 的范围必须写清**：`key_ops` 产出的东西有三类，只有第三类进这张对拍表。

| 类 | 例子 | 进对拍吗 |
|---|---|---|
| 输入 | 可打印字符（`TypeChar`）、`Enter`、`Backspace`、`Delete`、`Tab` | **不进** —— 菜单里不会有「输入一个 a」 |
| 导航 | `←→↑↓`、`Home`/`End`、`PgUp`/`PgDn`、`Ctrl+Home/End`、`Ctrl+←/→` | **不进** —— 它们是移动，而菜单只放「有名字的动作」。（`Ctrl+Home/End` 例外：它们**有**菜单项「文档开头/末尾」，属于下面第三类） |
| 命令 | 其余全部（保存、关闭标签、切主题、切标签……） | **进** —— 每个都必须在 `table()` 里有行 |

**本阶段的 `MENU_LESS_KEYS`（定稿，只有这三条）**

| 键 | 不放进菜单的理由 |
|---|---|
| `Ctrl+1`…`Ctrl+9` | 位置性快捷键（第 N 个标签）。菜单里对应的是「转到 → 下一个 / 上一个标签」；N 个标签各占一行会让菜单长度随标签数增长，而标签列表本来就在标题行的溢出钮里 |
| `Shift+Alt+1` / `Shift+Alt+0` | 大纲整折 / 整展（批次 4.2）。六张菜单里没有「大纲」相关项；它们属于大纲侧栏的上下文菜单（那一批没排期） |
| `Ctrl+↑` / `Ctrl+↓` | 视口首行 / 末行。它是**导航**（滚动到哪儿），不是有名动作；与 `Ctrl+Home/End`（跳文档首末）不同，后两者是用户会去找的动作 |

> 这份清单本身是**如实记录**：三条都是「键存在、菜单里没有同名的独立项」，而不是忘了加。
> 若将来有人把某个键从菜单里撤掉，这条清单一并要加一行理由 —— 否则断言 2 会红。

### 4.8 命中路由：一张表

```rust
pub enum ChromeHit {
    WindowButton(usize),   // 0 min / 1 max / 2 close
    Overflow,
    Tab { index: usize, close: bool },
    MenuBar(usize),
    Toolbar(usize),
    PathChip,
    Popup(PopupHit),       // 项 / 分隔线 / 边界
    TitleBlank,            // → HTCAPTION
    ChromeBlank,           // → 吞掉
    Body,                  // → 既有的正文命中
}
pub fn hit(rects: &ChromeRects, map: &ChromeHitMap, x: i32, y: i32) -> ChromeHit;
```

**顺序（唯一一处定义）**

| 序 | 判据 | 结果 |
|---|---|---|
| 1 | 菜单层开着且点在弹出层内 | `Popup(..)` |
| 2 | 菜单层开着且点在弹出层外 | `ChromeBlank`（**吞掉**） |
| 3 | 三个窗口控件 | `WindowButton(i)` |
| 4 | 溢出钮 | `Overflow` |
| 5 | 标签槽位（含关闭格） | `Tab{..}` |
| 6 | 菜单栏项 | `MenuBar(i)` |
| 7 | 工具栏按钮 | `Toolbar(i)` |
| 8 | 路径条 | `PathChip`（什么都不做，只为不穿透） |
| 9 | 标题行空白 | `TitleBlank`（→ `HTCAPTION`） |
| 10 | 菜单栏 / 工具栏空白（分隔线之间） | `ChromeBlank` |
| 11 | body | `Body` |

`apply_click`（`app.rs:8551`）**保持它的现有顺序**（快速打开 → 结果 → 大纲 → 侧栏 → 正文），
在它**之前**插入 `chrome::hit`，并且：

- `TitleBlank` 不会到达 `apply_click`（`WM_NCHITTEST` 把那次点击变成了窗口移动，收不到 `WM_LBUTTONDOWN`）。
- `ChromeBlank` / `PathChip` → 直接 `return`（吞掉）。
- `Tab` / `MenuBar` / `Toolbar` / `WindowButton` / `Overflow` / `Popup` → 各自的处理函数，全部 `return`。

`ChromeHitMap` 包含：`ChromeRects` + `tabbar::TabLayout` + `menu::BarLayout` +
`toolbar::Layout` + `menu::PopupLayout`（若开）。它由 `paint` **画完那一帧之后**写回
`AppState::chrome_last`（`Arc<ChromeHitMap>`，克隆一次 = 引用计数 +1，满足 NFR-8.7）。
这条与 `tabs_last_layout` / `tree_last_layout` 完全同源。

### 4.9 `toolbar.rs`

```rust
pub struct Button { pub command: Command, pub label: &'static str, pub width: i32, pub icon: Icon }
pub const BUTTONS: &[Button] = &[ /* FR-8.6.1 的 8 个 + 分隔线位置 */ ];
pub enum Icon { Save, Undo, Redo, Tree, Wrap, Preview, Find, ProjectSearch }

pub struct Layout { pub buttons: Vec<(Rect, usize)>, pub path_chip: Rect }
pub fn layout(region: Rect, scale: f32, has_doc: bool) -> Layout;
```

- 宽度：`6 + 16 + 4 + label_w + 6`，`label_w` 是**常量表**（中文 13 px：一个字 ≈ 13，
  「项目搜索」4 字 = 52）。**不调 `GetTextExtentPoint32W`** —— 与 `TAB_DIRTY_SLOT` 同一条理由，
  而且它保证「hover 时按钮不位移」。
- `layout` 的收缩顺序（拍板：文字标签始终显示）：
  ① 先删 `path_chip`；
  ② 仍不够时**从右端整组让出按钮**（`查找` → `项目搜索` → `预览` …），
     让出的按钮在这一帧不画、也不可点（`hit` 里没有它的矩形）；
  ③ 断言 `layout` **永不产生重叠矩形**，也**永不产生 `label_w == 0` 的按钮**。
  不做「只留图标」的形态 —— 那需要 tooltip 才能用，而 tooltip 是本阶段明确不做的（§6）。
- 图标：全部用 `MoveToEx/LineTo`（`Win32_Graphics_Gdi` 已有）画 16×16 的折线/矩形。
  每个图标的路径点写在 `Icon::strokes() -> &'static [[(i8,i8); 2]]`，纯数据 → 可单测
  「每个图标至少 2 段、全部落在 16×16 内」。

### 4.10 绘制：`Frame` 的新字段与次序

```rust
pub struct Frame<'a> {
    /* 既有字段一个不改 */
    pub chrome: Option<&'a ChromeBand>,   // None = classic（旧路径）
}

pub struct ChromeBand {
    pub rects: crate::chrome::ChromeRects,
    pub window: WindowControls,          // hover: Option<usize>, maximized: bool
    pub tabs: TabStrip,                  // 迁进来的那份（几何已在 tabbar 里算好）
    pub menu: MenuBarStrip,              // 顶级项 + 命中矩形
    pub toolbar: ToolbarStrip,
    pub path_chip: Option<Vec<u16>>,
    pub popup: Option<PopupStrip>,       // 覆盖层
    pub drop_indicator: Option<i32>,     // 拖拽排序的 2 px 竖线的 x
}
```

**`Frame::tabs` 保留**：`chrome.is_none()` 时它就是今天那份（classic 路径一行不改）；
`chrome.is_some()` 时它是 `None`，标签在 `chrome.tabs` 里。于是：
「两条互斥的绘制通道」在类型上可见，且**不会有人把同一帧的标签画两遍**（一条断言）。

**绘制次序（`draw_frame` 内，新增部分标 ←）**

```
1. 背景（whole_window 时全窗，否则按脏带）        ← 增加 title/menu/toolbar 三块
2. 标题行（底 + 标签 + 窗口控件 + 溢出钮）        ← 新
3. 菜单栏（底 + 六项）                            ← 新
4. 工具栏（底 + 按钮 + 分隔 + 路径条）            ← 新
5. 侧栏 / 结果 / 大纲 / 预览（从 body.top 起）    ← 改 y
6. 正文（行号 + 行 + 选区 + 光标 + 当前行）
7. 顶部通道（关窗面板 / 备份提示 / 输入条 / 搜索条，从 body.top 起） ← 改 y
8. 状态栏
9. 快速打开浮层（从 body.top 起）                 ← 改 y
10. 菜单层覆盖（弹出层 / 溢出列表 / 标签右键）     ← 新，最后画
11. IME 贴位（用 body.top）                       ← 改
```

**第 10 步必须真的最后**：它是本阶段唯一「盖住别人」的东西（其余都是分带）。
像素测试要有一条专门断言：「弹出层下面那一块（body 的像素）被换成了 popup_bg」——
这条能抓到「先画 popup 再画 body」的顺序错误。

### 4.11 主题与像素验收

**新增像素测试（`view/pixel_tests.rs` 追加 7 组；每组在 5 套主题上跑）**

| 组 | 断言 |
|---|---|
| 1 标题行 | 底色 = chrome_bg；活动标签底 = tab_active_bg；脏标记有墨迹；关闭格 hover 时 `×` 出现且底色变 |
| 2 窗口控件 | 三个矩形的 hover 底；关闭按钮 hover = `#C42B1C`（5 套同值）；最大化时中间图标不同 |
| 3 菜单栏 | 底 = chrome_bg；六项各有墨迹；打开态的项底 = chrome_active_bg |
| 4 弹出层 | 底 = menu_popup_bg、边界 = menu_popup_edge；勾选项有 `✓` 墨迹；禁用项墨迹**比可用项少**（用 `ink` 计数对比，不做字形比对） |
| 5 工具栏 | 按钮矩形有墨迹；hover 底；禁用按钮的墨迹计数 < 可用按钮 |
| 6 标签溢出 | 20 个标签在 640 px 下：`overflow.is_some()`、活动标签的槽位在 `tabs` 矩形内 |
| 7 遮挡与分带 | 侧栏/预览**不越界到 chrome**（chrome 区域里没有 tree_bg / preview 的颜色）；弹出层**真的盖住** body 的像素 |

**新增 `FrameStats` 字段**（`PDC_DEBUG_CHROME=1` 的证据链，与 `tabs_drawn` 同形状）：

```rust
pub title_h: i32, pub menu_h: i32, pub toolbar_h: i32,
pub body_rows_capacity: usize,
pub tabs_drawn: usize,        // 已有，语义改为「标题行里画的标签数」
pub tabs_first: usize,
pub overflow_drawn: bool,
pub menu_items_drawn: usize,
pub popup_rows_drawn: usize,
pub toolbar_buttons_drawn: usize,
pub drop_indicator_drawn: bool,
```

**文档一致性**：`theme.rs` 的 `ui_fields()` 从 17 项补到 **28 项**（顺序见 §1.8 的 ①②③），
README「多主题」那一行的「5×13 项 BGR 断言」同步改成「5×28 项」。**这三步各自一次提交**，
不要混进功能提交里。

### 4.12 探针与基准

**`--chrome-probe`（隐藏开关，与 `--wrap-probe` / `--reload-probe` 同一个形状）**

```json
{"probe":"chrome","chrome":"modern","scale":2.0,"client":[1024,640],
 "title_h":60,"menu_h":48,"toolbar_h":60,"status_h":68,"body_h":404,
 "body_rows":10,"tab_h":48,"tabs":3,"tab_first":0,"tab_slots":[[8,0,184,48],…],
 "overflow":null,"window_buttons":[[886,0,932,60],…],"ok":true}
```

它回答三个问题，且**不需要屏幕**：

1. 三行高度与 body 行数（NFR-8.8）；
2. 活动标签是否在可见窗口内（FR-8.3.10）；
3. 溢出钮 / 窗口控件 / 标签槽位是否互不重叠（§4.2 的公式）。

**chrome 的首帧成本怎么量（§8 第 2 项待定）**

两套候选，见 §8.1 的对比：

- **A（建议）**：不新开 bin。给 `FrameStats` 加 `chrome_us` / `body_us` 两个计时字段
  （与 §4.11 的新字段同一批），由 `startup` 基准印出来，并在 `-Verify` 里硬断言
  `chrome_us < 3000`。
- **B**：新开第 16 个 bin `chrome`。它必须同时更新四处（否则 `conformance/tests/docs.rs` 会红）：
  `benches/Cargo.toml` 的 `[[bin]]`、`run.ps1` 的 `-Bench` 列表、README 的基准表、
  以及最新一次 `-Bench` 的结果文件。

无论选哪一套，**「chrome 首帧成本」都必须是一个能被读到的数** ——
只靠「T1 没变差」推断是不成立的：T1 的波动（47–68 ms）比 chrome 的成本
（估计 1–3 ms）大一个量级。

---

## 5. 批次分解

> **纪律**：每批 = 一个**端到端可用**的需求，测试先写（或同批写），
> 一批一次提交，不混功能。批次 0 的探针结论必须**被同一阶段的功能批次消费** ——
> 不接受「只交探针」作为阶段成果（这条是 `.commandcode/taste` 里那条
> 「不接受只交付底层 + 探针」的直接落实）。
>
> **执行顺序**：批次 −1（纯文档与断言，不引入行为）→ 批次 0（探针，与批次 1 同一次验收）
> → 批次 1 → 2 → 3 → 4 → 5 → 6。批次 −1 之所以最前，是因为它修的
> 恰好是本阶段要依赖的两张表（键盘拦截顺序、主题字段清单）—— 带着错的文档做设计，
> 会让「菜单层插在哪一层」这种判断一开始就错。

### 批次 -1：先修文档与断言的既有分叉（**独立提交，不混功能**）

| 项 | 交付 | 判据 |
|---|---|---|
| −1.1 | 修 §1.7a 那三处文档（`tabbar.rs:71`–73、`CycleTab`、`ToggleSidebar`），改成「在输入条 / 关窗面板 / 搜索条 / 快速打开四层里被吞掉」并给理由 | 与代码逐条对得上 |
| −1.2 | 补一条 `key_ops` 测试：四种模式下 `Ctrl+Tab` / `Ctrl+W` / `Ctrl+B` 返回空 | **今天就能绿**；把行为改回去（让它们穿过）→ 红 |
| −1.3 | `ui_fields()` 补 3 项（`tree_bg` / `tree_fg` / `tree_error_fg`），17 → 20 | BGR 断言对 5 套 × 20 项都跑；故意把一个写成 RGB → 红 |
| −1.4 | README「多主题」那一行的「5×13 项」改成实际值 | 与 `ui_fields` 的长度一致（本条只到 20；28 在批次 4 之后） |

> 为什么把它单列成一批：这四项都是**既有**问题，改它们不引入任何新行为。
> 混进功能提交会让「本阶段新增了什么」在 diff 里不可读，也会让功能提交
> 承担一次「顺手修了三处文档」的历史（那种提交以后无法安全 revert）。

### 批次 0：探针与基线（**与批次 1 同一次验收**）

| 项 | 交付 | 判据 |
|---|---|---|
| 0.1 | 把「现状」量一遍：T1/T3/scroll/keystroke 的基线、窗口样式、`NCCALCSIZE` 行为 | 结果写进 `RESULTS-chrome.md` 第 1 节，数字带命令 |
| 0.2 | 自绘标题栏配方探针：候选 A / 候选 B 各建一个临时窗口，验**阴影 / 吸附 / 最大化客户区 / 200% DPI 下的 frame 厚度** | 四条各有结论；失败项 → 触发 Plan B |
| 0.3 | 把 FR-8 表并入 `SPEC.md` §2.8；README 加一行本文件链接 | 文档一致性测试不红 |
| 0.4 | **只写结论**：选定候选 A 或 B、最大化的内缩公式、200% DPI 下实测的 frame 厚度 | 写进 `RESULTS-chrome.md §1.4`，批次 1 直接引用（本文不改写成「已知答案」） |

> 批次 0 **不单独提交为「功能」**：它的提交是「探针 + 决策记录」，
> 而阶段验收以批次 1 的端到端可用为准。批次 0 的临时窗口探针在批次 1 完成后删除。

**怎么做红**：0.2 的探针若「阴影」与「吸附」不能同时保住，Plan B 必须被触发；
若有人跳过探针直接实现，批次 1 的截图验收会缺「阴影存在」这一项证据。

### 批次 1：自绘标题栏 + 窗口控件（FR-8.1 / 8.2 / 8.10 的 `--chrome`）

**状态：✅ 已交付（2026-11-26）。**

交付：`chrome.rs`、`view::draw_title_row`、窗口样式与消息分支、
三条 chrome 带里**只开 title**（menu/toolbar 高 0）、`--chrome=modern|classic`、
`--chrome-probe`、像素测试 `view/chrome_pixel_tests.rs`（8 条）。

**与计划的偏离（一项，说清楚）**：

- **`dirty.rs` 没有扩展**。计划里要给 chrome 开第四、第五个开关，实际没开：
  chrome 在脏区域上属于正文那一条矩形，代价是「滚动正文也会重画一次标题行」
  （一次 `FillRect` + 三个图标 + N 次 `DrawTextW`，实测 < 50 µs）。
  收益是 `dirty` 模块的每一条断言一行没动，`scroll` 帧仍然只失效 1 个矩形。
  开开关的时机应当是**批次 3**（菜单栏需要独立失效：下拉时只重画菜单那一条）。
- **`--chrome` 缺省是 `classic`**（计划里就是这么写的）—— 于是批次 1–5
  无论哪一批出问题，用户与 CI 看到的行为都不变。翻成 `modern` 是批次 6 的事，
  落点是 `ChromeMode::DEFAULT` 一行。
- **`AppState::window_maximized` 存在但只在 `WM_SIZE` / `WM_PAINT` 刷新**，
  没有在「双击标题栏」那条路径上单独更新 —— 它走的是 `SW_MAXIMIZE` → `WM_SIZE`
  → 刷新，链路已覆盖。

验收（逐条对账）：

- ✅ `--chrome=modern` 下无系统标题栏：`style=0x940F0000`（含 `WS_POPUP`）；
- ✅ **客户区覆盖整窗**：`window=1024x640 == client=1024x640`（192 DPI 实测）；
- ⏳ 拖动 / 双击最大化 / 四边缩放 / 系统菜单 / **Aero Snap** / **DWM 阴影** ——
  `WM_NCHITTEST` 与 `WM_NCCALCSIZE` 的代码在，但**只有人眼能验**
  （探针测不到，批次 0 就记着这条）。**这是本批次唯一的未验收项**；
- ✅ 最大化内缩现算（`(窗口−工作区)/2`）：代码在 `nccalc` 里。同样只有人眼能验；
- ✅ `t1_us_min` 无回归：成对跑 modern **36.5 ms** / classic **50.7 ms**（p50 62.5 / 63.6）；
- ✅ 滚动帧仍只失效 **1** 个矩形（`dirty` 一行没改）；
- ✅ 正文从 `body.top` 起：`the_gutter_column_never_covers_the_title_row` +
  真实的 200% DPI 像素断言 `the_title_text_is_never_truncated_at_either_dpi`。

**怎么做红**（三条都实测过）：

- 把 `draw_title_row` 从绘制路径摘掉 → 3 条像素断言同时红（底色 / 槽位墨迹 / hover）；
- 把 `body_top` 退回 `tab_h` → `the_gutter_column_never_covers_the_title_row` 红，
  报文正是「标题行 (0,1) 被行号槽底色盖住」；
- 把「有文件」那条构造路径上的 `parsed.chrome = chrome` 注释掉 →
  `chrome_is_parsed_in_both_forms_and_on_both_construction_paths` 红
  （`left: None, right: Some(Modern)` —— 那个静默回退的真 bug）。


### 批次 2：多标签页迁入标题行（FR-8.3 / 8.3a / 8.7 的溢出与右键）

**状态：✅ 已交付（2026-11-26）。** 取证见
[RESULTS-batch-2.md](RESULTS-batch-2.md)。

交付：`tabbar::layout_in`（溢出窗口、关闭格、hover）、`TabStrip` 迁入 `ChromeBand`、
**单文档的「活动标题单元」**（FR-8.3a）、中键关闭、`Ctrl+1..9`、标签右键菜单三项、溢出列表、
`Documents::position_of` 复用、`close_tab_now` 的参数化（今天它只关 `active`，`app.rs:6291`；
本批改成 `close_tab_now(hwnd, run, index)` 并让 `Ctrl+W` 传 `active_index()`）。

验收：

- **1 个文档**：`layout_in` 的 `slots` 为空、标题行画出活动标题单元（脏标记 + 文件名 + 关闭格）；
  `n=1 → 2 → 1` 三次的标题左缘 x 相同（FR-8.3a.7）；
- **2 个文档**：出现两个等宽槽位，活动标签底 = `tab_active_bg`；
- **20 个标签、窗口 640 逻辑宽**：活动标签始终可见（三种 `first` 值各一条断言）；
- 中键关脏标签 → 走同一个未保存确认面板（不是直接丢改动）；
- 右键 → 复制完整路径，剪贴板内容 == `buffer.path()`；
- 单文档时 `Ctrl+1` / `Ctrl+Tab` 吞键无动作、没有标签右键菜单。

**怎么做红**：`layout_in` 的 `first` 恒 0 → 第 20 个标签被 `Ctrl+Tab` 切到却看不见（探针 `tab_first` 不变）；
中键分支写成直接 `close` → 脏标签的改动丢失（有测试用临时文件对拍落盘内容）；
把单文档分支写成「也分配一个槽位」→ FR-8.3a.2 的像素断言红（文件名左缘差 > 1 px）。

### 批次 3：菜单栏（FR-8.4 / 8.5 / 8.7 的弹出层 / 8.9）

交付：`commands.rs`（表 + 上下文 + `ops()` + 四条交叉断言）、`menu.rs`（状态机 + 布局 + 命中）、
`view::draw_menu_bar` / `draw_popup`、`WM_SYSKEYDOWN`/`WM_SYSCHAR`、菜单层拦截、
`Alt`/`F10`/方向键/`Enter`/`Esc`/助记、标签右键迁到同一 `Popup`。

验收：

- 六张菜单的每一项都能用鼠标与键盘各触发一次，效果与对应键位**完全一致**（交叉断言 1–4）；
- 菜单开着时打字不进文档（测试：打开菜单 → 投 3 个 `WM_CHAR` → 文档长度不变）；
- `Esc` 两级退出（`Popup → MenuBar → Document`）；
- 菜单期间 `Document` 读字节 = 0（用 core 的读计数器）。

**怎么做红**：把 `commands` 表里某一项的 `accel` 改成 `Ctrl+Shift+Q` → 交叉断言 1 红；
把拦截层放进 `run_op` 而不是 `key_ops` → 「菜单开着时 `WM_CHAR` 进文档」那条红；
把 `Esc` 实现成一级退出 → 状态机单测红。

### 批次 4：工具栏（FR-8.6）

**状态：✅ 已交付（2026-11-26）。** 取证与逐条验收见
[RESULTS-batch-4.md](RESULTS-batch-4.md)。

交付：`toolbar.rs`、`Icon::strokes()` 的 8 个图标、`view::draw_toolbar`、路径条、
hover/按下/禁用、收缩顺序、像素测试第 5 组。

验收：

- 8 个按钮的 hover / 按下 / 禁用三态各有一条像素断言；
- 开关类按钮的按下态与菜单勾选态同源（改一处状态，两处一起变 —— 用一条测试同时断言）；
- 三种窗口宽度下的收缩顺序（路径条先消失、再只留图标、最后断言 `min_width`）。

**怎么做红**：把按钮宽度改成「按文字测量」→ hover 时按钮位移（像素测试的矩形对不上）；
把路径条画在按钮之前 → 窄窗口下路径条盖住按钮（`layout` 单测的矩形重叠断言）。

### 批次 5：拖拽排序（FR-8.12）

**状态：✅ 已交付（2026-11-27）。** 取证见
[RESULTS-batch-5.md](RESULTS-batch-5.md)。

交付：`tabbar::Drag`（阈值、落点、指示线）、`Documents::move_buffer`、
`view` 的 2 px 指示线、`Esc`/失焦取消。

验收：

- 拖过阈值才重排；小于阈值 = 点击（两条测试）；
- 重排后：5 个缓冲的内容指纹不变、`active` 指向同一个文件、标签顺序变了；
- `Esc` 取消后顺序与拖之前逐项相同。

**怎么做红**：把阈值改成 0 → 「单击标签」变成「拖一下又放回去」（点击那条断言红）；
`move_buffer` 里写成 `swap` 而不是 `insert` → 4 个以上标签的顺序断言红。

### 批次 6：默认切换 + 收尾

**状态：✅ 已交付（2026-11-27）。** 缺省切换、帮助 / README / SPEC 同步、
全量复测与 `run.ps1 -Verify` 见 [RESULTS-chrome.md](RESULTS-chrome.md)。

| 项 | 判据 |
|---|---|
| 缺省 `--chrome=modern` | 参数单测；README/`--help` 同步 |
| 全量复测 T1 / T3 / scroll / keystroke / 五套主题像素 / `--chrome-probe` | 写进 `RESULTS-chrome.md` |
| README 三处（能干什么 / 能力表 / 快捷键）+ SPEC 阶段六状态 | `run.ps1 -Verify` 全绿 |
| 删除批次 0 的临时窗口探针 | 代码里 grep 不到该选项 |

> **为什么默认值放在最后一批**：前五批任何一批出问题，用户/CI 的行为都不变
> （`classic` 是缺省）。这也让每一批都能独立回滚（改一个缺省值即可）。

---

## 6. 明确不做（附理由）

| 项 | 理由 |
|---|---|
| **「打开…」对话框**（`Ctrl+O`） | 需要 `GetOpenFileNameW` + 多选 + 路径去重（同一个文件已开着就切过去）。它是独立的一批，与 chrome 无关。菜单里因此**没有这一项**（宁可没有，也不放一个假的） |
| **「帮助」菜单 / 关于** | 仓库没有 about 通道，也没有「无路径的缓冲」这条能力（`Documents` 的 I1 假设每个缓冲对应磁盘路径）。硬做等于给 `Document` 开一个「空文件」入口 |
| **子菜单** | v1 的六张菜单都能在一层放完。子菜单要多两级命中、多一个横向展开方向与边界回退 —— 收益为零 |
| **滚动菜单** | 最长一张 ≤ 12 项（§2.4.8 有单测）。真需要时再说 |
| **原生菜单**（`SetMenu` / `CreatePopupMenu`） | 与 5 套主题冲突（系统菜单用系统色）、与自绘标题栏冲突（它会挤 NC 区）、且它自己在 `user32` 里再套一层状态 |
| **工具栏自定义 / 图标主题** | 本阶段零配置（NFR-3.1 的「零配置可用」） |
| **标签撕离成新窗口 / 分屏** | 需要窗口生命周期管理（多 `WindowRun`）、跨窗口的 `Documents` 共享、拖放的 OLE 交互 |
| **标签分组 / 固定标签** | 与「按打开顺序」的单层模型冲突，且没有用户需求驱动 |
| **tooltip**（标签全路径 / 按钮说明） | 需要鼠标悬停计时器 + 一个浮层 + 一套「什么时候该消失」的规则。本阶段用**工具栏右端路径条**替代「看全路径」这个需求 |
| **Mica / Acrylic / 窗口圆角** | DWM 效果在 Win10/11 行为不同，且要 alpha 通道（GDI 是实色）。与「零配置、可预测」冲突 |
| **系统高对比度模式跟随** | 今天 5 套主题也不跟随它；本阶段不新增一个「第 6 套主题」 |
| **UI Automation / 无障碍** | 今天整窗都是自绘（GDI 文本），没有 UIA 树。chrome 加进来不改变这件事，也不在本阶段改 |
| **菜单项在打开期间实时更新** | 反向：**冻结**（§2.4.6）。实时更新会让项在光标下跳动 —— 用户点到的可能不是他看到的 |
| **把 `key_ops` 改成走 `commands` 表** | 键盘是唯一稳定的输入通道，改写它会把本阶段的风险扩大到全窗口。一致性用断言守 |
| **让 `Ctrl+Tab` / `Ctrl+W` / `Ctrl+B` 穿过模式拦截** | 三处文档说它们「不被吞」，但代码实际吞掉（§1.7a）。本阶段只**修文档**，不改行为 —— 改行为会让「输入条开着时切标签」这类动作生效，而那时用户正在回答一个带对象的问题（跳到哪一行 / 哪个文件）。这是**行为变更**，要单独决策 |
| **让菜单层抢在 `Ctrl+Shift+F/O/V` 之前** | 那三个键在 `key_ops` 里比菜单层更早返回，所以菜单开着时它们仍然生效（结果列表会开在菜单下面）。本阶段如实记录、不修 —— 修它要重排 `key_ops` 的六层，那不是 chrome 的活 |

---

## 7. 风险与回退

| # | 风险 | 影响 | 对策 |
|---|---|---|---|
| 1 | **自绘标题栏丢 DWM 阴影** | 窗口看起来「浮在桌面上没边」 | 候选 A 保留 `WS_THICKFRAME`（阴影通常来自它）；失败 → 候选 B（`DwmExtendFrameIntoClientArea` 1 px）；两者都失败 → **Plan B** |
| 2 | **吸附（Aero Snap）失效** | 拖到屏幕边缘不再分屏，用户以为是系统坏了 | 走 `HTCAPTION` + `DefWindowProcW` 的移动循环（系统自带吸附）；探针必须实测，不能靠「应该可以」 |
| 3 | **最大化时 chrome 被裁 8 px / 盖住任务栏** | 标题行或状态栏缺一块 | `WM_NCCALCSIZE` 在最大化时按系统 frame 内缩；探针在 200% DPI 上量两次（最大化/还原） |
| 4 | **T1 回归** | 硬指标破坏（p50 ≤ 60 ms） | 批次 0 基线 + 每批 `-Verify` 的 `t1_us_min` 硬断言（≤ +2 ms）；chrome 首帧只有 Fill + DrawText |
| 5 | **hover 让 `WM_MOUSEMOVE` 变重** | 鼠标划过窗口掉帧 | 只在目标变化时投邮箱（NFR-8.7）；单测「同一点移动 100 次 = 0 次请求」 |
| 6 | **命中与绘制分叉** | 点到看不见的东西 / 点不到看得见的东西 | `ChromeHitMap` 与 `ChromeBand` 来自**同一次** `paint`；像素测试第 1–7 组 + `hit` 的单测 |
| 7 | **菜单状态与键盘分叉** | 菜单点了没反应 | §4.7 的四条交叉断言 |
| 8 | **200% DPI 下正文行数不足** | 可用性 | 度量表（§2.0）+ NFR-8.8 的 `body_rows ≥ 8` 硬断言；不够就调三行常量（一次改动，五处测试会替你验证） |
| 9 | **`--chrome=classic` 被新代码污染** | 「关掉时逐字节等价」失守 | classic 走 `chrome: None` 的旧分支；一条测试断言 `chrome.is_none()` 时 `draw_frame` 不调用任何新函数（用 `FrameStats` 的新字段全 0 判定） |
| 10 | **窗口样式改动影响既有的 `is_visible` 断言 / 截图脚本** | 测试或脚本红 | `is_visible` 读 `WS_VISIBLE`，与 caption 无关；截图脚本按窗口矩形裁，改为按客户区 + 固定偏移（截整窗） |

### Plan B（触发条件与内容）

**触发条件**（任一条，且候选 A/B 都修不动）：

1. 阴影与吸附**不能同时**保住；
2. 最大化客户区在 200% DPI 上无法稳定等于工作区；
3. T1 `t1_us_min` 回归 > 5 ms（超过预算两倍，说明样式改变本身有代价）。

**内容**：保留系统标题栏（`WS_OVERLAPPEDWINDOW` 不变），
只交付 **菜单栏 + 工具栏 + 标签栏（仍在 body 顶部，26 px）**，并把
FR-8.1 / 8.2 / 8.12 标为「未实现（配方不可行，附探针数据）」。
Plan B 是**降级交付**，必须在 `RESULTS-chrome.md` 顶部写明触发的是哪一条、
数据是什么 —— 不允许悄悄换目标。

---

## 8. 已拍板 / 待核实

> **状态（2026-11-26）：1 / 3 / 4 / 5 / 6 已定**（你在定稿对话里当场拍板）；
> 只剩 **2（是否加 chrome 基准）** 待回答 —— 它是什么见 §8.1。

| # | 事项 | 结论 | 落在哪一批 |
|---|---|---|---|
| 1 | **自绘标题栏做不做**（Plan A） | ✅ **做**（Plan A）。批次 0 探针若证明阴影/吸附不可兼得，仍按 §7 触发 Plan B | 批次 1 |
| 2 | **是否加第 16 个基准 `chrome`** | ⏳ **待定** —— 见 §8.1（它是什么、为什么不加也能验收、加了多花什么） | 批次 1 或 6 |
| 3 | **标签栏在单文档时是否显示** | ✅ **不显示**（保留 `refresh_tabs` 的既有判据）：单文档时标题行画「活动标题单元」，设计见 §2.3.1 | 批次 2 |
| 4 | **工具栏是否显示中文文字标签** | ✅ **显示**（图标 + 文字，永不成「只有图标」的形态，见 8.6.8） | 批次 4 |
| 5 | **窗口最小尺寸 360×200 逻辑像素** | ✅ **接受**（`WM_GETMINMAXINFO` 里给下限） | 批次 1 |
| 6 | **200% DPI 下正文 10 行** | ✅ **接受**（不动默认窗口尺寸；`body_rows ≥ 8` 作为硬断言） | 批次 1 |

### 8.1 第 2 项到底是什么（你问的那个基准）

**「基准」不是目标，是一个测量程序。** 仓库今天有 15 个（`benches/` 下的
`gen` / `open` / `bw` / `probe` / `tb2` / `scroll` / `edit` / `startup` / `tier` /
`keystroke` / `save` / `search` / `highlight` / `diff` / `lines`），一个 bin 回答一个问题，
输出一行 JSON，`run.ps1 -Bench` 跑全部并把结果落 `benchdata\results\<时间戳>.json`，
`run.ps1 -Verify` 再对其中 10 项做硬断言（超了就红）。

**新的 `chrome` 基准会问的是这一个问题：**

> 「把三行 chrome 加进首帧之后，**首帧多花了多少微秒**；
> `draw_frame` 里 chrome 那一段占多少；切一次标签重画多少像素？」

它之所以**可能**值得单开一个 bin，是因为现有 15 个 bin **都不能单独回答它**：

| 现有 bin | 它测什么 | 为什么答不了「chrome 成本」 |
|---|---|---|
| `startup` | `main` → 首帧提交的**总** T1 | 总时长里含映射、排版、索引启动…… chrome 只占其中几毫秒，被噪声淹掉（T1 p50 本来就在 47–68 ms 之间波动） |
| `scroll` | 滚动帧与每帧读字节 | chrome **不在滚动路径**上（滚动只重画 body），它答不了「首帧多花多少」 |
| `keystroke` | 按键 → 屏幕更新 | 同理，chrome 不参与 |

也就是说：**不加这个基准，chrome 的首帧成本就只能靠「T1 没变差」间接推断** ——
而 T1 的波动（47–68 ms）比 chrome 自身成本（估计 1–3 ms）大一个量级，
那种推断是**测不出来的**。这正是本项目一贯反对的「看起来验过了」。

**加了它的代价**：一个 `[[bin]]`（约 80 行，与 `startup` 同一个骨架）+
一次 `-Bench` 的时间（毫秒级）；以及 `conformance/tests/docs.rs` 那三条测试
会要求它在 `run.ps1`、README 基准表、最新结果文件里**各出现一次**（三处都要改）。

**如果嫌它麻烦，有一个更轻的替代**（我的建议其实偏向这个）：
**不新开 bin，而是在 `startup` 里加两个字段**

```json
{"probe":"startup", "t1_us":…, "first_frame_total_us":…,
 "first_frame_chrome_us":…,     ← 新：draw_frame 里 chrome 那一段的耗时
 "first_frame_body_us":…}       ← 新：正文那一段
```

做法是给 `FrameStats` 加两个计时字段（和 §4.11 的新字段同一批加），
`startup` 直接把它们印出来。代价是 4 行代码 + 一次 `-Bench` 结果更新，
收益是「chrome 成本」这个数**同样能被看到、也能被 `-Verify` 硬断言**
（例如 `first_frame_chrome_us < 3000`）。

| 选哪个 | 加 `chrome` bin | 在 `startup` 里加两个字段（建议） |
|---|---|---|
| 能看到 chrome 成本 | 能 | 能 |
| 需要改 `run.ps1` / README 基准表 / conformance | **三处都要改** | 不用（`startup` 已在） |
| 实现量 | ~80 行新 bin | ~4 行 + 两个 `FrameStats` 字段 |
| 「问题与答案」的隔离度 | 一个 bin 一个问题（本项目惯例） | 混进 `startup`，但字段名写明 |

> 我倾向**后者**：这个项目里「一个 bin 一个问题」的惯例是为了让每个数字有唯一的
> 出处；而 chrome 成本与首帧成本是**同一个问题的两个分量**，放在一起比拆开更可读。
> 如果你想要前者，我就按前者做 —— 这只是取舍，不是对错。

---

## 9. 依据索引

| 结论 | 依据位置 |
|---|---|
| 窗口样式与建窗参数 | `crates/platform/src/win32.rs:349`–385（`WS_OVERLAPPEDWINDOW`、1024×640、坐标钉死） |
| `wnd_proc` 只处理少数消息，其余交 `DefWindowProcW` | `crates/shell/src/app.rs:6943`–6956 |
| 标签栏让位与 `TopChannel::ORDER` | `crates/shell/src/tabbar.rs:40`–73、`:243`–306 |
| 只有一个文档时不画标签栏 | `crates/shell/src/app.rs:10211`–10220 |
| 等宽 / 挤不下不画 | `crates/shell/src/tabbar.rs:346`–402 |
| 脏区域三个开关 | `crates/shell/src/dirty.rs:34`–135 |
| `invalidate` 最多两个矩形 | `crates/shell/src/app.rs:11186`–11229 |
| `page_rows` 没扣标签栏（已知偏差） | `crates/shell/src/app.rs:7202`–7205、`crates/shell/src/view.rs:1632`–1655 |
| 顶部通道四占者的 `.or_else()` 链 | `crates/shell/src/app.rs:10560`–10578 |
| 命中顺序（快速打开 → 结果 → 大纲 → 侧栏 → 标签 → 正文） | `crates/shell/src/app.rs:8551`–8700 |
| `key_ops` 是纯函数、模式拦截在它内部（**真实顺序以 7702–7924 的 return 为准**） | `crates/shell/src/app.rs:7698`–7924 |
| **三处文档与代码分叉**（`Ctrl+Tab` 是否被模式拦截吞掉） | 文档：`crates/shell/src/tabbar.rs:71`–73、`app.rs:7357`–7361、`app.rs:7379`–7385；代码：`app.rs:7702`–7710、`:7859`、`:7892`–7894；解释它的注释：`app.rs:7975`–7983 |
| `UiColours` 20 个字段，而 `ui_fields()` 只列 17 项（文件树三色漏了） | `crates/shell/src/theme.rs:70`–143、`:528`–553 |
| `UiColours` 20 个字段与 `tree_bg == tabbar_bg` 的设计意图 | `crates/shell/src/theme.rs:70`–143 |
| 像素画布（DIB + `ink`） | `crates/shell/src/view/pixel_tests.rs:26`–186 |
| `Documents` 的不变量 I1–I6 与 `close` 的释放顺序 | `crates/shell/src/documents.rs:36`–66、`:449`–467 |
| 模态选择的既有决策（自绘面板，不嵌套消息循环） | `crates/shell/src/close.rs:10`–31 |
| 文档一致性测试的判据 | `crates/conformance/tests/alignment.rs:1`–30、`tests/docs.rs` 的 `the_five_themes_are_admitted_everywhere` |
| T1/T3/scroll/keystroke 的当前数字 | [phase-4/RESULTS-phase-4.md §1](../phase-4/RESULTS-phase-4.md)、[README](../../README.md) 的三张实测表 |
| 「一条不会红的断言等于没有断言」 | [phase-3/RESULTS-phase-3.md §4](../phase-3/RESULTS-phase-3.md) |
| 软换行的「关掉时逐字节等价」纪律（本阶段照抄它的形状） | [phase-4/RESULTS-batch-1.md §2](../phase-4/RESULTS-batch-1.md) |
