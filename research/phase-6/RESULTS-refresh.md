# 修复：状态变了、画面跟不上（失效区 / 最大化状态 / 尺寸变化）

> 阶段六收尾后的一次**横向审查**。任务原文：「做一下完整的代码分析，看看有没有
> 哪种状态变化速度很快、但页面刷新跟不上的情况。比方最大化的时候会保留原先的
> 状态，然而经过一次闪烁才会消失。类似的问题做一个详细的审查和修复。」
>
> 结论：**找到 6 处**同一类缺陷，全部修复；另有 3 处**确认存在但不属于本类**
> 或**刻意保留**的边界，逐条记在最后一节。

---

## 1. 这类缺陷的定义

本项目把「画什么」拆成三段：

```text
状态变化（改 AppState / WindowRun）
   ↓  ① 记账：DirtyRegion（哪几条带脏了）
   ↓  ② 通知：InvalidateRect（把矩形交给系统）
   ↓  ③ 绘制：WM_PAINT → BeginPaint 的失效矩形 → draw_frame(frame.dirty)
```

「状态变了、画面跟不上」有四种形态，判据各不相同：

| 形态 | 判据 | 用户看到 |
|---|---|---|
| **A. 少画** | 系统失效区 ⊋ 自记脏区 | 旧窗口内容留在屏幕上（旧状态栏 / 旧标题行） |
| **B. 晚画** | 状态写了 `pending`，但没人调 `invalidate` | 变化要等下一次鼠标 / 按键才出现 |
| **C. 画旧** | `paint` 读的镜像字段没人按新状态刷新 | 内容按旧尺寸 / 旧状态画（侧栏底部空白、图标不换） |
| **D. 多画** | 一次状态变化触发多次同步重绘 | 整片内容闪（拖选时最明显） |

D 在本仓库早已有针对性修复（`invalidate_later`，见 `app.rs` 的「拖选闪烁」注释），
本次不动它。A / B / C 各找到实例。

---

## 2. A：少画 —— `WM_PAINT` 只信自己记的脏区域

### 症状

最大化 / 拉伸窗口后，**旧窗口尺寸下的内容留在屏幕上**：标题行停在旧宽度、状态栏
出现在旧位置（于是看起来像「两条状态栏」）、正文停在旧右缘。再等一次整窗失效
（用户点击、切标签、系统再发一次 `WM_SIZE`）才「闪一下」恢复。

### 因果链（`crates/shell/src/app.rs`）

```text
WM_SIZE
  ├─ pending = whole
  ├─ InvalidateRect(None)              ← 系统失效区 = 整个客户区
  └─ return（不 UpdateWindow）

消息泵（on_msg）在处理下一条消息之后跑 `poll_*` / `run_op`
  └─ 一条 WM_MOUSEMOVE / 一次 poll 把 pending 改成 title_only / body_only
       └─ invalidate() 末尾 UpdateWindow —— 同步走一遍 WM_PAINT
            ├─ BeginPaint 给的失效矩形仍是**整窗**（WM_SIZE 那次还没被消费）
            ├─ 旧代码只按 pending 画标题行
            └─ EndPaint 把整窗失效区标记为已处理
                 → 其余四条带再也不会收到 WM_PAINT
```

`AppState::last_painted` 那条注释其实已经写对了一半：「`BeginPaint` 拿到的失效
矩形才是真正要画的」。但实现选的是 `pending`，并且理由是「宁可多画一块」——
而 `pending` 在这一刻**比真实失效区小**，方向正好反了。

### 修复

- 新增纯函数 `DirtyRegion::for_paint_rect(pending, chrome, w, h, status_h, paint_rect)`：
  `pending ∪ 「paint_rect 覆盖到的带」`；`paint_rect` 盖住整个客户区时直接退化成
  `whole_window`。
- `WM_PAINT` 把 `ps.rcPaint` 传给 `paint`；`paint` 用**本帧**的 chrome 几何
  （与 `draw_frame` 同一份 `ChromeRects`）判「哪几条带被这次失效区碰到」。
- 删掉 `AppState::last_painted`：系统要求重画时 `ps.rcPaint` 就是答案，不再用
  「上一帧画过什么」猜。
- `invalidate_with` 记账从**覆盖**改成**合并**：一个消息间隙里两处状态变化不再
  互相抹掉对方的脏位。

### 为什么这不会把「只重绘脏矩形」变成「整窗全刷」

`for_paint_rect` 只在两种情况下扩大区域：① 系统真的要求整窗（`WM_SIZE` / 首帧 /
主题切换）；② `pending` 漏了而失效区盖住了某条带。正常的滚动 / hover / 状态栏
更新仍然只画一条带 —— 7 条新单测逐条钉住（`dirty::tests`）。

### 验证

- `a_narrow_pending_never_shrinks_a_whole_window_paint_rect`：**造红方式**是把实现
  换回「只用 pending」。
- `a_title_band_paint_rect_repaints_only_the_title` / `a_body_paint_rect_repaints_only_the_body`：
  防止修 A 时把 R5 的精确重绘弄丢。
- `the_five_bands_tile_the_whole_client`：五条带铺满客户区，是「按失效区推带」的
  前提。

---

## 3. B：晚画 —— 状态写了 `pending`，但没人发重绘

### 找到的一处

`then_maybe_quit` 的 `Stay` 分支（「为退出而保存」失败 / 取消 / 期间有新输入）：

```text
poll_save 的失败分支
  ├─ set_save_status(…失败…)
  ├─ invalidate(status_only)      ← 同步画完，pending 被清空
  └─ then_maybe_quit(…)
       └─ note_close_prompt(run, true)   ← 只写 pending = body_only
                                          ← 没有 invalidate！
```

结果：保存失败的提示出现了，但「关窗面板」要等下一次鼠标移动 / 按键（任何一次
`invalidate`）才顺带画出来。用户看到的是「保存失败，但没问我怎么办」。

### 修复

`Stay` 分支补 `refresh_tabs(run)` + `invalidate(body_only)`，与 `request_close`
的 `Ask` 分支（`6498` 那一带）同一套动作。

### 审查方法（其余 60 处 `pending` 写入）

对 `app.rs` 的每一处 `s.pending = …` / `s.pending.merge(…)` 做了「同一函数内是否
有 `invalidate`」的扫描，其余命中都是**刷新辅助函数**（`refresh_tree` /
`refresh_results` / `refresh_outline` / `refresh_preview` / `refresh_quick` /
`set_content` / `set_message` / `repaint_status_bar`），它们的调用方各自负责失效；
逐条核对过调用点。唯一的漏网就是上面那一处。

---

## 4. C：画旧 —— 缓存 / 容量没人按新状态刷新

### 4.1 `window_maximized` 只由 `WM_SIZE` 写

字段文档与 `nchittest` 的注释都写着「缓存由 `paint` / `WM_SIZE` 刷新」，但
`paint` 从来没有写过它 —— 写入点只有 `WM_SIZE`。

后果：窗口已经最大化、但这一次状态变化没有伴随 `WM_SIZE`（尺寸恰好没变 / 只改
状态位 / 系统在两次 `WM_SIZE` 之间派发了 `WM_PAINT`）时，标题行画的是**旧的**
「最大化」图标，`WM_NCHITTEST` 也按旧状态返回四条可缩放边。

修复：`refresh_maximized(hwnd)` —— 一次 `IsZoomed` + 回写缓存，`paint` 开头每帧
调一次；`WM_SIZE` 复用同一次查询的返回值。单测
`the_maximized_cache_follows_the_system_every_frame`（造红方式：只读缓存）。

### 4.2 尺寸变化后侧栏 / 预览 / 浮层的「一屏几行」不重算

`WM_SIZE` 更新的是 `AppState` 里够得着的量：`page_rows`、状态栏容量、状态栏文字。
而下面这些是**主线程**按 `client_size(hwnd)` 算的，窗口过程拿不到 `WindowRun`：

| 组件 | 函数 | 依赖 |
|---|---|---|
| 文件树 | `refresh_tree` | 客户区高度 → 一屏几行 |
| 结果列表 | `refresh_results` | 高度 → 行数；宽度 → 截断列数 |
| 大纲 | `refresh_outline` | 高度 → 行数 |
| 预览 | `refresh_preview` | 宽高 → 折行与一屏行数 |
| 快速打开 | `refresh_quick` | 宽高 → 浮层布局 |

于是最大化之后的第一步画面里，侧栏停在小窗口那几行、底部一条空白；预览少几行；
浮层停在旧宽度。直到用户滚动 / 按键才补上。

修复：

- `WM_SIZE` 只置 `SIZE_PENDING`（原子），理由与 `INDEX_TIMER_HIT` 完全相同：
  窗口过程不做需要 `&mut WindowRun` 的活。
- 消息泵末尾消费：`if take_size_pending() { refresh_after_resize(hwnd, &mut run) }`。
  位置在「本轮所有 `ScrollOp` 执行完」之后 —— 因为 `window_button_click` 的
  `ShowWindow(SW_MAXIMIZE)` 会**同步派发** `WM_SIZE`；也正好在「下一条消息（可能是
  `WM_PAINT`）被 `GetMessage` 取走」之前，所以紧接着那一帧画的就是新内容，
  不会「先旧后新」闪一下。
- `refresh_after_resize` 只重算**开着**的面板；一个都没开就不补重绘（`WM_SIZE`
  末尾那次 `InvalidateRect(None)` 已经够）。

### 真窗口 A/B（200% DPI，同一文件 `crates/shell/src/main.rs`，侧栏开着）

| 构建 | 2000×1240 客户区 | 最大化（3840×2064） | 还原 |
|---|---|---|---|
| 修复前（HEAD） | **9 行** | **9 行**（应 ~44） | 9 行 |
| 修复后 | **24 行** | **44 行** | **24 行** |

修复前的最大化截图里，侧栏只有 9 行、下面是一整块旧背景（
[refresh-prefix-maximized.png](data/shots/refresh-prefix-maximized.png)）；
修复后侧栏铺满 44 行（[refresh-fixed-maximized.png](data/shots/refresh-fixed-maximized.png)），
还原后回到 24 行且没有残留（[refresh-fixed-restored.png](data/shots/refresh-fixed-restored.png)）。

> 复跑命令：`pwsh research/phase-6/verify-refresh.ps1 -Exe <editor.exe> -Tag <名字>`
> （脚本走 `cmd /c` 并把 **stdout 也**重定向 —— `console::plan` 只看 stdout
> 类型，stdout 是控制台时它会把 stderr 一起换成 `CONOUT$`，`2> log` 就抓不到东西）。

---

## 5. 修复清单

| # | 位置 | 改法 | 测试 |
|---|---|---|---|
| 1 | `app.rs::paint` / `WM_PAINT` | 用 `ps.rcPaint` 与 `pending` 取并集 | `dirty::tests::*`（7 条） |
| 2 | `dirty.rs` | `for_paint_rect` + `overlaps` / `contains` | 同上 |
| 3 | `app.rs::invalidate_with` | `pending` 记账改成 `merge` | 既有 `merge_is_a_union` |
| 4 | `app.rs` | 删掉 `last_painted` | 编译期 |
| 5 | `app.rs::refresh_maximized` | 每帧以 `IsZoomed` 为准回写 | `the_maximized_cache_follows_the_system_every_frame` |
| 6 | `app.rs` + `main.rs` | `SIZE_PENDING` + `refresh_after_resize` | `wm_size_tells_the_main_thread_to_recompute_the_panels`、`a_resize_rebuilds_the_visible_panel_mirrors` |
| 7 | `app.rs::then_maybe_quit` | `Stay` 分支补重绘 | 代码路径（无 HWND 可断言） |

顺带把 `paint` 里的 `dpi_scale(hwnd)` 收敛成**一帧一次**：chrome 几何、脏区判定与
`draw_frame` 现在必定用同一个 `scale`（原来三次独立查询，跨一次 `WM_DPICHANGED`
就会在同帧算出两套几何）。

全量测试：`cargo test --workspace` **1740 passed / 0 failed**（本批 +11；shell 911）。

---

## 6. 确认存在、但本次**不**改的边界

1. **`WM_DPICHANGED` 完全不处理**。跨屏拖动时系统会发它；本程序每帧现取
   `dpi_scale`，字体与几何会在**下一次重绘**跟上，但没有「收到 DPI 变化 → 立刻整窗
   失效」这一步。系统为跨屏通常也会改窗口尺寸（于是有 `WM_SIZE`），所以日常路径
   不露馅；真要支持多屏混用，应在 `WM_DPICHANGED` 里 `SetWindowPos` 到建议矩形并
   置 `SIZE_PENDING`。记在这里，不在这次「刷新滞后」的修复里顺手做（那是另一条
   需求：多显示器 DPI 支持）。
2. **命中测试读「上一帧画出去」的几何**（`s.chrome` / `tabs_last_layout` /
   `tree_last_layout` / …）。这是刻意设计：用户点的是他眼睛看到的那个矩形，而
   「将要排的」与「屏幕上显示的」在刚 resize 的那一瞬间不同。副作用是 resize 之后
   到第一帧之间的一次点击可能落在旧矩形上；修复 1/3 之后这个窗口期已经被压到
   「同一轮消息之内」，保留现状。
3. **同步 `invalidate` 一次状态变化一次重绘**。滚动 / 键入路径刻意同步（基准测的是
   单帧耗时），拖选路径走 `invalidate_later`。合并成「每轮消息最多一帧」会动到
   `benches/scroll` 的口径，不在本次范围。

---

## 7. 复现与验收

```powershell
# 单测（含本批 11 条新断言）
cargo test -p projectdocs-shell

# 全量（含 conformance 文档一致性）
cargo test --workspace

# 真窗口 A/B：修复前 = HEAD 构建出的 editor.exe；修复后 = 当前工作树
# （`editor-prefix.exe` = 先把本提交 `git stash` 掉、`cargo build -p projectdocs-shell`，
#   再把 target\debug\editor.exe 复制出来；两次构建都是 debug，避免 release 的 LTO 干扰对比）
pwsh research/phase-6/verify-refresh.ps1 -Exe .pdc-tmp/editor-prefix.exe -Tag prefix
pwsh research/phase-6/verify-refresh.ps1 -Exe target\debug\editor.exe    -Tag fixed
```

`prefix` 那次应看到三档尺寸都是同一行数（9），`fixed` 那次应看到
`24 → 44 → 24`。两者都不依赖人工看屏幕就能判定 —— 这正是一条**可复跑**的
「刷新跟得上状态」的证据。

