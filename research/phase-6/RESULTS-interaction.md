# 交互缺陷修复 —— 滚轮 / 拖选闪烁 / 选区偏移

> **这份文档记实测与修复，不写计划。** 阶段六（chrome）的计划在 [PLAN.md](PLAN.md)。
> 修复时间：2026-11-26。基线提交 `c6217d5`。

## 0. 三条用户报告的缺陷

1. 窗口打开后，鼠标滚轮无法上下滚动。
2. 选定一段文字时，窗口会闪烁。
3. 选定的长度达不到鼠标位置；选区与文字/鼠标有偏移。

结论：**2 与 3 是两条真 bug（已修，各带造红验证）；1 经实测代码路径正常，
根因在窗口激活状态与滚轮路由，需要你确认复现条件**（§3）。

---

## 1. 滚轮：代码路径已实测正常

### 1.1 取证明方式

用一个 `PostMessage(WM_MOUSEWHEEL)` 探针直接向编辑器窗口投滚轮消息，
读 `PDC_DEBUG_SCROLL=1` 打出的 `scroll move` 行与退出时的 `located_line`：

```
# 8 MiB 文件，从顶部向下滚 3 格（delta=-120）
scroll move: top_line=3 bytes=131072 status_changed=true
scroll move: top_line=6 bytes=131072 status_changed=true
scroll move: top_line=9 bytes=131072 status_changed=true
located_line=10

# 从第 100 行向上滚 2 格（delta=+120）
scroll move: top_line=99 bytes=131072 status_changed=true
scroll move: top_line=96 bytes=131072 status_changed=true
```

**滚轮的方向、步长（3 行/格）、读取量（128 KiB）、状态栏刷新全部正确。**

### 1.2 用真实滚轮事件也验证过一次

把窗口 `SetWindowPos(HWND_TOPMOST)` 之后，用 `mouse_event(MOUSEEVENTF_WHEEL)`
发真实滚轮事件，同一个窗口同样报出 `top_line=3 → 6 → 9`。
所以「消息路由到 `apply_scroll`」这一段是通的。

### 1.3 那么为什么你看到滚不动

`crates/platform/src/win32.rs:472` 的 `show()` 用的是
**`SW_SHOWNOACTIVATE`**：窗口显示但**不激活**。这是 R2 的决定性实测结论
（`SW_SHOW` ≈ 100–110 ms vs `SW_SHOWNOACTIVATE` ≈ 9–14 ms），
**T1 ≤ 60 ms 只有不激活的前提才可能达到**（`win32.rs:452`–465）。

而不激活的窗口在真实交互里有两条已知影响：

| 影响 | 说明 |
|---|---|
| 滚轮可能被别的窗口收走 | 本机 `SPI_GETMOUSEWHEELROUTING = 2`（发给光标下窗口），此时正常；但在 `= 0`（发给**焦点**窗口）的机器上，焦点在别的窗口 → 编辑器收不到滚轮 |
| 键盘/鼠标点击要先点一下 | 第一次单击既定位光标、也激活窗口 |

**这是一个设计取舍，不是代码缺陷。** 我没有擅自改成抢前台 —— 那会直接破坏
T1 预算（R2 的实测差距是 10 倍）。若你的复现是「窗口在后面/没点过就滚不动，
点一下之后能滚」，那正是这条；可选修法见 §3。

---

## 2. 拖选闪烁 + 选区偏移（两条真 bug，已修）

### 2.1 字宽/行高/行号槽：命中侧**猜**，绘制侧**测**

`app::metrics()` 过去是：

```rust
let row_h  = view::scaled_line_height(scale);      // 常量 × scale
let char_w = (row_h as f32 * 0.55) as i32;         // 猜
let gutter = (5 * char_w + row_h / 2).max(56);     // 另一个猜
```

而绘制侧 `view::Geometry::measure` 用的是 `GetTextMetricsW` 的
`tmAveCharWidth` / `tmHeight`，行号槽是 `digits × char_w + GUTTER_PADDING`。

**实测分叉**（造红实验打出来的真值，scale=1）：

```
assertion `left == right` failed: 命中侧字宽 11 与绘制侧 8 分叉（scale=1）
```

差 **37.5%**。后果：

- 同一个鼠标 x 被算成更靠前的列 → **选区不贴文字**；
- 行号槽 `max(56)` vs 真实 `digits×8+10 = 50`（96 DPI）/ `digits×16+20 = 100`（200%）
  → 正文左缘整体偏移。

修法：新增 `view::body_metrics(scale, top_line, rows_drawn)` ——
**建同一支字体、问同一台 GDI、用与绘制逐字相同的算式**。
`app::metrics()` 与 `current_grid()` 都改为调它。

### 2.2 列数：三处 `(w - 100)` 魔数

`app` 里三处都是 `((w - 100).max(0) / char_w) as u32`，而绘制侧是
`(width - text_x) / char_w`，`text_x = gutter_w + TEXT_LEFT_PAD`。
`100` 与行号槽毫无关系 → 排版列数**每一档都偏少**，最后几列永远画不出来
（`caret` 又把鼠标 x 夹到 `columns`）→ **拖到最右边也选不满一行**。

修法：新增 `app::body_columns(hwnd, client_w)` 作为唯一来源，
三处调用点全部改过去。

### 2.3 闪烁：每秒上千次「同步全屏重绘」

`WM_MOUSEMOVE`（左键按着）每来一条就投一个 `ClickAt{drag:true}`，而
`take_op()` 只合并 `Scroll`，**不合并拖动**。于是每次鼠标移动都走：

```
apply_click → refollow → rebuild_viewport（读 ≤128 KiB + 重排一屏）
            → invalidate → UpdateWindow（**同步**走一遍 WM_PAINT）
```

`WM_PAINT` 的第一件事是 `FillRect` 成背景色，再逐行画字。GDI 没有双缓冲，
于是「刷背景 → 画字」每秒重复上千次 —— 就是肉眼看到的**闪**。

同时主线程被这些必被丢弃的中间帧占满，鼠标事件积压，
选区**追不上鼠标**（这是「选不满」的第二个成因）。

修法两条：

| 修法 | 位置 |
|---|---|
| 邮箱也合并连续拖动（与滚动同一条纪律：中间帧没有任何可观察结果） | `take_op` / `coalescible` / `same_kind` |
| 拖动路径改用 `invalidate_later`（只标脏，让系统合并 `WM_PAINT`） | `refollow_with(..., sync=false)`，由 `apply_click` 的 `drag` 分支传 `false` |

滚动**仍然同步**（`scroll` 基准量的是单帧耗时）；拖动量的是流畅度 ——
两者判据不同，所以分成两条路径，理由写在各函数的文档里。

另外，`measure_body_font` 加了按 `scale` 的缓存：一次命中路径上它会被调 4 次，
而每次都要建字体 + 建 DC + 度量（约 10 µs）。

---

## 3. 需要你确认的一件事（滚轮）

请回答：**是不是「先点一下窗口，滚轮就能滚」？**

- **是** → 那就是 `SW_SHOWNOACTIVATE` 的既有取舍（§1.3）。可选修法：
  ① 首次单击时 `SetForegroundWindow`（激活但保持 T1）；
  ② 不管；③ 改成 `SW_SHOW`（会破坏 T1 预算，不建议）。
- **否**（点了也滚不动） → 那就是另一条路径，请告诉我文件名/行数/是否滚得动一点点
  （比如只在文件头还是完全不动），我按同样的探针法继续定位。

---

## 4. 新增的回归断言（都会红）

| 测试 | 判据 | 造红验证 |
|---|---|---|
| `view::pixel_tests::hit_testing_metrics_match_what_is_actually_painted` | 命中侧字宽 == `FrameStats.char_width_px`（两种 scale） | 退回 `row_h×0.55` → **命中 11 vs 绘制 8** 红 |
| `view::pixel_tests::the_hit_testing_gutter_matches_the_painted_one` | 命中侧行号槽 == `FrameStats.gutter_width`（两种 scale × 两种行号位数） | 混入旧魔数 100 → **命中 88 vs 绘制 100** 红 |
| `app::tests::consecutive_drags_coalesce_into_the_last_one` | 6 次连续拖动合并成 1 次，且留下**最后**一个 | 去掉 `coalescible` 的拖动分支 → 红（6 个逐个交出） |
| `app::tests::scroll_and_drag_do_not_merge_with_each_other` | 滚动与拖动**不许**互相合并 | 同上 |
| `app::tests::a_non_coalescible_action_flushes_what_came_before_it` | `Save` 之前的拖动先执行完（保序） | — |
| `app::tests::a_click_that_is_not_a_drag_is_never_coalesced` | 单击不合并（双击/三击靠它计数） | — |

> 第二条的**第一版是假断言**：它用 `(w - columns_per_row × char_w)` 反解正文左缘、
> 容差一个字宽 —— 把旧魔数 100 放回去它照样绿。改成直接对
> `FrameStats.gutter_width` 精确比较之后才真的会红。这条教训写进测试文档里了。

---

## 5. 修复过程中我自己引入的一个死锁（如实记录）

第一版把 `metrics()` 改成「自己去 `with_cell` 读 `viewport.top_line`」（行号槽宽依赖
行号位数，所以它需要 `top_line`）。结果**整个 shell 测试进程挂住**：
`cargo test` 停在 `running 1 test`、CPU 占用 **0.02 s**、十几分钟没有任何输出。

根因：`metrics()` 有一个调用点在 **`with_cell` 的闭包内部** ——
`refollow_with` 里那句 `s.caret_px = caret_pixel(...)`，而 `caret_pixel` 又要 `gutter`。
`CELL` 是一把**不可重入**的 `std::sync::Mutex`，同一线程再取一次就是自我死锁。

**这段代码里本来就有一模一样的先例**（`app.rs` 的 4.4 预览测试注释）：

> 第一版这里又取了一次，整个测试进程当场死锁（`cargo test` 挂住 10 分钟没有任何输出）。

修法：`metrics()` 拆成两个 —— `metrics_for(scale, top_line, rows_drawn)`
（**不取锁**，由调用方把已经拿到的视口信息传进来）与 `metrics_global(hwnd)`
（在锁外取一次）。`caret_pixel` 改为接收 `gutter` 参数，**绝不自己取锁**。

> 定位方法记下来，因为它比结论更值钱：**CPU 占用 0.02 s + 无输出 = 阻塞，不是忙循环**。
> 于是不必怀疑算法，直接找锁。之后用 `git stash` 回到基线确认「基线全绿」，
> 再用二分（先只回退 `metrics`，再只回退缓存，再只回退 GDI）一次定位到那一行。

---

## 6. 全量验证

```
cargo build --release -p projectdocs-shell   → 0 warnings
cargo test --release -p projectdocs-shell    → 787 passed / 0 failed / 3.84s
                                              （基线 780 passed / 3.36s；+7 条新断言）
cargo test --release -p projectdocs-conformance → 全绿（4 + 4 条文档一致性）
```

> **两条如实记录的坑，都在这台机器上实测过**：
>
> 1. `crates/core` 的 `delete_past_the_end_is_rejected_as_an_inconsistent_op`
>    在 `--release` 下**必红** —— 它断言的是 `debug_assert!`，而 release 把它关掉了
>    （`cargo test -p projectdocs-core <name>` 在 debug profile 下通过）。
>    这是既有设计，与本次改动无关，但**它会让 `cargo test --workspace` 停在那里**
>    —— `core` 一失败就不再往下跑，shell 那个目标要单独跑一次。
> 2. `target/debug` 下 `editor-*.exe` 偶尔会被外部进程（杀毒/索引）占住，
>    链接报 `LNK1104: 无法打开文件`。换 `--release` profile 即可绕开。


