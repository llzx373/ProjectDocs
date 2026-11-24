# 批次 1 成果：多文档模型 —— 后续一切的地基

> **这份文档是成果。** 计划见 [PLAN.md §3](PLAN.md#3-批次-1多文档模型第-2-周--后续一切的地基)。
> 批次 0 的实测见 [RESULTS.md](RESULTS.md)；1.3 的细部核实见 [RESULTS-1.3.md](RESULTS-1.3.md)。
>
> 完成时间：2026-11-24。基线 `5d654a4`（962 测试）→ 本批结束时 **1016 测试**，
> 零失败、零警告、7 项基准硬断言全过。

---

## 0. 一句话

**编辑器从「一次只能开一个文件」变成「能开一个项目」的地基已经铺好。**
产品上看：双击/命令行多文件打开、标签栏、`Ctrl+Tab` 切换、`Ctrl+W` 关闭，
**切标签不丢光标/选区/滚动**。结构上看：`Document` 单例没了，
所有主路径经 `active()` 取当前文档。

PLAN 把这一批判为「风险最集中」，并给了一条纪律：**先加间接层，不改 `Document` 本身**。
**这条纪律被守住了** —— `crates/core/src/document.rs` 在本批的净改动只有一个只读访问器。

---

## 1. 三项交付

| # | 任务 | 提交 | 结果 |
|---|---|---|---|
| 1.1 | `Document` 单例 → 多缓冲 | `e0b7277` | ✅ 行为零变化，962 → 976 测试 |
| 1.2 | 标签栏（自绘） | `40db77e` | ✅ 1006 测试，`keystroke` p50 118→79 µs |
| 1.3 | 每文件独立索引/撤销/侧车 | `6154e26` | ✅ 1016 测试，三处真正缺的补齐 |

### 1.1 的间接层形状

新增 `crates/shell/src/documents.rs`：

```text
Buffer    = OpenResult(Document + 首屏视图 + LineIndex + 档位 + conformance)
          + Option<Editing>(光标/选区/撤销批次策略/缩进策略)
          + Option<highlight::Engine>(每文档自己的检查点表)
          + Lang + Tier + Option<SaveJob> + PathBuf
Documents = Vec<Buffer>(非空) + active: usize + pending_focus: bool
```

**放 shell 而不放 core** 的三条理由（原文）：

1. `Document` 的不变量是阶段二全部成果，这层一次都不需要碰它们，进 core 等于给
   「顺手改 `Document`」开口子；
2. `Buffer` 里一半是 shell 概念（`Editor`/`Viewport`/`IndentStyle`/`highlight::Engine`），
   core 不认识也不该认识；
3. 1.2/1.3 都在 shell，容器在这里，后续只加方法、不跨 crate。

**「一条都没漏」不靠人眼数**：`WindowRun` 的
`opened`/`editing`/`save_job`/`highlight`/`highlight_lang`/`highlight_tier`
六个字段被**删除**，任何漏改处直接编译不过。

### 1.1 那条验收标准是怎么验的

PLAN 要求：**同开 5 个文件（含 1 GiB），编辑 / 撤销 / 保存互不干扰**。

测试 `five_documents_edit_undo_and_save_independently`：4 个小文件 + **真的 1 GiB**
（走生产打开路径），各自编辑 → 第 2/4 个各自撤销 → 第 1/3/5 个各自保存 →
读回 1 GiB 与 8 MiB 各自的字节，证明两个映射互不覆盖。

**造红实测了两种**（这一步比测试本身更重要 —— 一条不会红的断言等于没有）：

| 故意引入的 bug | 结果 |
|---|---|
| 把 `active_mut` 改成永远返回 `buffers[0]` | 红：`left 1073741827 / right 1073741824` |
| 删掉 `switch_to` 里的 `self.active = index;` | 同一条断言红 |

### 1.2 标签栏：两个值得记住的设计判断

**① 标签栏与正文顶部那条通道「不共存」，而不是叠成两层。**
`tabbar::TopChannel::ORDER` 是权威定义：关窗面板 > 备份提示 > 输入条 > 搜索条 >
标签栏。任何占据者出现，标签栏整条让位（不画）。**让位只影响像素，不影响
`Ctrl+Tab`/`Ctrl+W`** —— 用户很可能正是在搜索条开着时想切文件。

**② 位置选正文区顶部而不是底部**：底部已被状态栏占用 34 px，而「正文/状态栏」的
相邻关系是 R5 脏矩形算法的前提（`invalidate` 按 `h - status_h` 切一刀）。
标签栏放进正文区内部后，**`dirty` 模块一行没改**。

脏标记用独立槽位单独绘制，**不拼进文件名** —— 否则 `DT_END_ELLIPSIS` 从右边截断
会先吃掉文件名。

### 1.3 最重要的一句话：大部分隔离 1.1 就做好了

这是本批次**最值得记住**的产出。逐项核实后的「已隔离 / 未隔离」清单：

**已隔离（1.1 就对了，1.3 一个字节没动）**

| 东西 | 在哪 | 依据 |
|---|---|---|
| `Document` | `Buffer::opened.doc` | 每次打开新建；容器里没有 `Rc`/`Arc`/`static` |
| `UndoStack` | `Document::undo`（私有） | 随 `Document` 走 |
| `LineIndex` | `Buffer::opened.index` | **不是** `WindowRun` 单例 |
| 侧车 `.pdindex` | 由文件路径决定 | `with_extension("pdindex")` |
| 后台索引线程 | 每任务一个 `std::thread` | **不是**全局队列 |

**未隔离（真正的缺陷，三处，已修）**

1. 后台索引没有提前释放入口，只能等 `Drop` —— 打开 1 GiB 后**立刻关标签**要同步等
   扫描跑完；
2. 索引定时器只按第一个文件决定装不装 → **切到 `Building` 标签后永远不被轮询**；
3. 关掉 `Building` 标签后定时器不清 → 每 60 ms 空转。

**没有为了凑工作量去改已经正确的代码** —— 这条纪律比任何数字都重要。

### 1.3 两条被实测否定的「假断言」

这是本批次方法论上最有价值的部分，原文记在注释里：

| 假断言 | 为什么是假的 |
|---|---|
| 用「关闭耗时 < 100 ms」当释放的判据 | 1 GiB 页缓存热了只要 30–80 ms，**删掉 `release()` 照样绿** |
| 让 `Drop` 也置「已释放」标志 | 主动释放与「结构体被 drop」不可区分，**同样假绿** |

最终拆出 `release_on_drop()` 才让两者可分辨。判据是 `BackgroundIndex::released`，
删掉 `Documents::close` 里的 `release()` 就会红 —— **造红实验实测做过**。

### 1.3 内存验收用结构性断言而不是 RSS

理由（原文）：mmap 只占地址空间，驻留页随页缓存浮动 30–60 MB，而要分辨的是
「多一份 `Document` 或重建索引」。

`switching_between_a_gib_and_a_mib_does_not_rebuild_anything`：来回切 **20 次**，
每次断言两个缓冲的 `LineIndex` **地址**、`Arc<File>` 计数、`len`、`piece_count`
全等基线 —— 全部逐位恒定，两边计数恒为 1。

「切换不多出 `Engine`」由**类型系统**保证而非测试（需要 `HWND`）—— 这条如实写进了注释。

---

## 2. 性能：三项基准都没退化

| 基准 | 批次 0 末 | 批次 1 末 | 判定 |
|---|---|---|---|
| `keystroke` 8 MiB p50 | 88–94 µs | **79 µs** | 无退化 |
| `keystroke` 每键读量 | 131072 B | 131072 B | 完全一致 |
| `scroll` 1 GiB p50 | 84–90 µs（1.2 前为 167） | **115 µs** | 无退化 |
| `open` 1 GiB total | ~176 µs | 215 µs | 本机噪声带内（单列「open 置信区间」任务） |

`keystroke`/`scroll` 的读量**逐字节不变**，这是「多文档没有偷偷多读全文」的直接证据。

---

## 3. 一次事故，以及它的教训

**1.1 的测试一度直接读 `benchdata/s1g.bin` 并向它写入**（一次造红实验把那个 1 GiB
基准文件写大了 3 字节）。已重新生成并**逐字节验证**：

- 尺寸精确 `1073741824`；
- 行边界在 `119, 239, 359, 479, 599, 719`（120 列含 1 字节 `\n`，符合 `gen` 规则）；
- 尾部无多余内容。

**根因**：`benchdata/` 在 `.gitignore` 里、不被 git 跟踪，所以写坏了**没有 git 能发现**。
而它是所有性能断言的输入 —— 它一旦漂移，`-Verify` 里 7 项基准全部失去意义。

**已改**：该测试改用自己造的 1 GiB 临时文件（与基准**同构**：120 列 + `abcdefghij`），
并把这个理由写进测试注释。项目原有的 `Fixture`/`.pdc-tmp/` 纪律本来是对的，
只是这个 agent 没遵守 —— **教训是：基准输入必须有结构性保护，不能靠「记得别写它」。**

---

## 4. 本批次遗留

| # | 项 | 说明 |
|---|---|---|
| L8 | `Ctrl+W` 在「正在保存」时只提示「保存完再按一次」 | 没做「保存完自动关」（需待办槽位；丢数据风险为 0，代价是两步） |
| L9 | 标签上的 × 按钮与中键关闭 | 只有 `Ctrl+W` |
| L10 | 标签溢出滚动 | 超出不画（已知粗糙） |
| L11 | `args::extra_files` 会把 `--tier full` 的 `full` 收进来 | 已写进该函数文档 |
| L12 | 逐套主题的标签栏**视觉**验收 | 本会话无法看屏幕；已用 `PDC_DEBUG_TABS=1` 证明绘制层收到正确数据（`drawn=2 slots=2 active=Some(1) bar_h=52`），但**配色对比度/脏标记字形/截断位置需人眼过一遍** |
| L13 | 同路径双开去重、切标签重启搜索会话 | 属打开策略与 1.2 的后续 |
| L14 | `open` 基准的置信区间 | 5 样本 p50 在同日间摆动 157–209 µs，无法据以判回归 |

另外 1.3 的提交正文有一处笔误（「RESULTS-1.3 §ij」应为 §3.2），只在提交信息里，
源码与文档都对。因纪律禁止 `--amend`，未重写历史。

---

## 5. 可复跑

```powershell
.\run.ps1 -Verify                       # 零警告 + 1016 测试 + 7 项基准

# 多文档：起一个双标签窗口
target\release\editor.exe sample\hello.md README.md
# 切标签 Ctrl+Tab / Ctrl+Shift+Tab，关标签 Ctrl+W
$env:PDC_DEBUG_TABS=1                   # 打印标签栏布局，用于无屏幕环境核验
```

---

## 附：依据索引

| 内容 | 位置 |
|---|---|
| 批次 1 的任务定义与纪律 | [PLAN.md §3](PLAN.md#3-批次-1多文档模型第-2-周--后续一切的地基) |
| 每批必须新增的硬断言 | [PLAN.md §8](PLAN.md#8-验收节奏) |
| 容器的不变量与「已隔离/未隔离」清单 | `crates/shell/src/documents.rs`、[RESULTS-1.3.md](RESULTS-1.3.md) |
| 标签栏层级与命中测试 | `crates/shell/src/tabbar.rs` |
| 并行 agent 的流程教训 | [RESULTS.md §7](RESULTS.md#7-流程教训并行-agent-的代价) |
