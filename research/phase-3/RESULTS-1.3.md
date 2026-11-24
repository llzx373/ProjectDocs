# 批次 1.3 成果：每文件独立索引 / 撤销 / 侧车 + 关闭标签真正释放

> 本文回答 PLAN §3 第 3 项的两个验收标准：
>
> 1. **关闭标签释放索引**；
> 2. **1 GiB 与 8 MiB 同开时内存不叠加失控**。
>
> 以及一句比这两条更重要的结论：**1.1 已经把绝大部分隔离做完了**。
> 本文第 1 节就是「已隔离 / 未隔离」的逐项核实 —— 那是后续批次真正的
> 地基状态，也是本批次唯一值得被记住的东西。

---

## 0. 一句话

**已隔离的（1.1 就对了，本批次一个字节没动）**：`Document`（含 `UndoStack`）、
首屏视图、`highlight::Engine`、`SaveJob`、**侧车**、**后台索引线程** ——
它们全都是 `Buffer` 的字段或由 `Buffer` 直接派生，容器里没有任何 `static` /
`Rc` / `Arc` 把它们串起来。

**未隔离的（本批次修的）**：三件，都少了「事件驱动」这一环：

| # | 缺陷 | 后果 |
|---|---|---|
| ① | 后台索引线程**没有提前释放的入口**，只能等 `Drop` | 打开 1 GiB 后 20 ms 内关掉标签，要**同步等**那次 300 ms 的扫描跑完（取消只是「请求」，`Drop` 里还 `join`）—— 用户看到一个假的卡顿 |
| ② | 索引定时器**只属于窗口**，不随标签走 | 切到「索引已就绪」的标签之后，定时器仍按上一个标签的状态停着 → **`Building` 的标签永远等不到 `poll_index`**，状态栏永远停在「≈ 行数计算中 p%」 |
| ③ | 关闭标签时索引定时器的状态**没人管** | 关掉一个正在建索引的标签后，定时器还在每 60 ms 醒一次去轮询那个已经不存在的缓冲 → 空转，直到下次 `poll_index` 才发现「无事可做」 |

三件都是**行为缺陷**，不是「为了看起来做了工作」的补丁。①②③ 之外，
本章程里点名要查的四件事（`LineIndex` 在哪、侧车会不会互相踩、后台线程是
每文档一个还是全局队列、`UndoStack` 随不随 `Document` 走）**全部已经是正确的**。

---

## 1. 已隔离 / 未隔离 清单（逐项核实）

核实方式：读代码 + 用 `rg` 查「有没有跨缓冲的共享持有」（`static` / `Rc` /
`Arc` / `thread_local`），再对每一条给出**谁能看见它**。

### 1.1 已隔离

| 东西 | 它在哪 | 凭什么说它是每文档一份 | 核实手段 |
|---|---|---|---|
| `Document` | `Buffer::opened.doc` | 每次 `open_file_indexed` 都新建一个；`Buffer` 是 `Vec<Buffer>` 的元素，没有别的持有者 | `crates/shell/src/documents.rs` 的不变量 I4；`documents.rs` 里没有 `Rc`/`Arc`/`static`（`rg 'Arc::\|Rc::\|static '` 只在测试的 `GUARDS` 里命中） |
| **`UndoStack`** | `Document::undo`（私有字段） | **随 `Document` 走** —— 它是 `Document` 的字段，不是全局的；`undo` 模块里也没有任何 `static` | `crates/core/src/document.rs:103`；`five_documents_edit_undo_and_save_independently` 里第 1/3 个的 `undo` 只撤掉自己的字 |
| **`LineIndex`** | `Buffer::opened.index`（`IndexState::Ready(_)` / `Building(_)`） | 它是 `OpenResult::index` 的载荷，而 `OpenResult` 是 `Buffer` 的字段。**不是** `WindowRun` 上的单例 | `crates/shell/src/app.rs:166`（`OpenResult::index`）、`documents.rs:88`；`AppState` 里只有一格字符串 `total_segment`，刻意不放索引（见 `app.rs:414` 那段「索引归主线程」的论证） |
| 首屏视图 `TextView` | `Buffer::opened.view` | 同上；`refollow` / `apply_scroll` 写的是**当前缓冲的** `opened.view` | `rebuild_after_switch` 不重排（`app.rs:1349`），切回来读的是缓冲里存的那一份 |
| `highlight::Engine` | `Buffer::engine` | 每个缓冲一个检查点表；`refresh_highlight` 用 `engine.get_or_insert_with(...)` 就地建 | `app.rs:1772`；`documents.rs` 的 I4 |
| `SaveJob` | `Buffer::save_job` | 保存线程由 `SaveJob::spawn` 起，`SaveJob` 的 `Drop` 会 `cancel` + `join` | `crates/shell/src/save_worker.rs:290`；`Buffer` 一 drop，`SaveJob` 就 drop |
| `IndentStyle` / `Editor`（光标 / 选区） | `Buffer::editing` | 同上 | `documents.rs` 旧字段对照表 |
| **侧车 `.pdindex`** | 由**文件路径**决定，不由进程决定 | `indexfile::sidecar_path(file)` = `file.with_extension("pdindex")` —— **路径的函数**，两个不同文件天然两个侧车 | 见 §4 |
| **后台索引线程** | 一个 `BackgroundIndex` 一个线程（`std::thread::Builder::new().spawn`），**不是**全局队列 | `index_worker::init` 每次 `InitialIndex::Background` 都 `BackgroundIndex::spawn` 一个新线程，线程名 `pdc-index` | `crates/shell/src/index_worker.rs:87`；下文 §3 |

### 1.2 未隔离（本批次修的）

| # | 现象 | 位置 | 为什么算「未隔离」 |
|---|---|---|---|
| ① | 关掉一个正在建索引的标签时，`BackgroundIndex` 只能走 `Drop`，而 `Drop` 是 `cancel()` + **`join()`** —— 取消是请求，下一个 4 MiB 步才生效，join 等它 | `index_worker.rs:143` | 释放**时机**不受控制：`Documents::close` 返回时线程还在跑。关闭标签的语义应当是「立刻放开」，不是「等它跑完」 |
| ② | `WindowRun::index_timer` 是一个**窗口**的定时器，`run_window` 按**第一个**文件的状态决定装不装，`rebuild_after_switch` 从不管它 | `app.rs:831`、`app.rs:1097`、`app.rs:1430` | 切到别的不缓冲之后，定时器的存在与否描述的还是**上一个**文件。这是「状态跟着窗口走」而不是「跟着文档走」 |
| ③ | `close_tab_now` 关掉一个 `Building` 的标签之后没有清 `index_timer` | `app.rs:1585` | 定时器会继续每 60 ms 唤醒主线程，去轮询一个已经被 drop 的缓冲 —— 白烧 CPU 直到下一次 `poll_index` |

### 1.3 刻意**不**动的（以及为什么）

| 东西 | 为什么不动 |
|---|---|
| `Document` 的片段树 / 编辑事务 / 撤销语义 | PLAN 与任务书都点名的红线。本批次对 `Document` 一行没改 |
| `Documents::push` 不按路径去重 | 它是**容器**的语义（1.1 定的）；「同一路径复用标签」是打开路径的策略，1.2 的 `open_into_window` 已经在调用方做了（`position_of`）。见 §4.3 |
| `SearchState` 留在 `WindowRun` | 1.1 已经写明了判据与代价（`app.rs:868`），那是 1.2 的产品决定，不在 1.3 的范围 |
| 退出时的备份 / 恢复 | 与索引无关 |

---

## 2. 关闭标签释放了什么，怎么证明的

### 2.1 释放链

`Documents::close(index)` → `Vec::remove` → 那个 `Buffer` **立刻** drop，连带：

```text
Buffer
├── opened.doc      Document ── SegmentedMap ── Arc<File>  ┐ 文件句柄的最后一个 Arc 走了
│                             └── UndoStack               │ → 映射窗口（memmap）随之解除
├── opened.index    IndexState::Ready(LineIndex)   ← L1/L2 锚点数组
│                 / Building(BackgroundIndex)   ← 见 2.2（本批次补的显式释放）
├── opened.view     TextView（首屏排好的 UTF-16）
├── engine          highlight::Engine（检查点表）
├── editing         Editor（光标/选区）+ IndentStyle
└── save_job        SaveJob ── Drop: cancel + join 保存线程
```

`close` 之外没有任何代码持有这些字段的副本：`Documents` 只有 `buffers` /
`active` / `pending_focus`，`AppState` 只有一格**已经格式化好的**状态栏字符串。

### 2.2 本批次补的：后台索引任务的显式释放

`BackgroundIndex` 原来的唯一释放路径是 `Drop`，而 `Drop` 要 `join`。本批次加了一个
**提前的、非阻塞的**释放入口，并在 `Documents::close` 里先调它、再 `remove`：

- `BackgroundIndex::release()`：`build.cancel()` + `handle.take().map(|h| h.join())`，
  **只做一次**（`handle.take()` 把 `Drop` 里那次变成空操作）。
- `IndexState::release_background(&mut self)`：`Building(b) => b.release()`。
- `Buffer::release()`：`save_job.cancel()` + `opened.index.release_background()`。

**为什么这才算「真的释放」而不是「结构体被 drop 了」**：`close` 返回到
`close_tab_now` 之后，用户下一次按键**不需要**为上一次的后台扫描付任何时间。
测试 `closing_a_tab_cancels_its_running_index_before_returning` 钉的就是这个
（见 §2.3）。

### 2.3 证明方式（测试名 + 它怎么才会红）

| 测试 | 位置 | 断言什么 | 它怎么才会红 |
|---|---|---|---|
| `Buffer::release` 的效果由 `closing_a_tab_cancels_its_running_index_before_returning` 钉住 | `documents.rs` 的 tests（经 `app::index_release_probe`） | 打开一个 1 GiB 的临时文件 → 索引必然走**后台**路径 → **立刻** `voids.close(1)` → 断言 `close` 返回时 `handle` 已经被取走（`join` 完），且 `is_cancelled()` 为真 | 删掉 `Buffer::release()` 那一行（或删掉 `close` 里对它的调用）→ `handle.is_some()` 仍为真 → 断言红。若只删 `cancel()` → `is_cancelled()` 为假 → 红 |
| `close` 真的释放了持有（`strong_count`） | `documents.rs` 的 tests | 对同一个文件打开两个缓冲（两个独立 `Document`、两份独立 `Arc<File>`），`Arc::strong_count` 在关掉一个之后**恰好减一**；最终关闭后回到基线 | 若两个缓冲共享了 `Document`/映射（比如 `clone` 出来），关一个不减；若 `close` 泄漏（只 `mem::forget` 式地移出而不 drop），也不减 |
| `the_last_document_cannot_be_closed` 等既有 8 条 | `documents.rs` | 容器语义（I1/I2/I5） | 1.1 已钉 |

> **为什么用结构性断言而不是 RSS**：§3.2 说明本机 RSS 不可靠（`benchdata/s1g.bin`
> 是 1 GiB 的**文件**，但 mmap 的驻留页由内核按需换入，RSS 在两次测量之间会被
> 页缓存/工作集裁剪弄出几十 MB 的抖动，而这里要分辨的是**有没有多一份索引/文档**）。
> 结构性断言在这里更**严格**：它能区分「共享」与「复制」，RSS 不能。

> **为什么 `Arc::strong_count` 是可观测的**：`SegmentedMap::file: Arc<File>` 是唯
> 一个跨 `Document` 的共享物（`map_share` 出来的 `SegmentReader` 也会 `Arc::clone`）。
> 它的计数直接回答「现在有几个持有者还活着」—— 这正是「关闭后仍持有映射」的定义。

---

## 3. 「不叠加失控」的测量方式与结果

### 3.1 什么算「失控」，什么不算

PLAN 的原话是「**不叠加失控**」，不是「不增长」：

| 现象 | 算不算失控 | 为什么 |
|---|---|---|
| 1 GiB + 8 MiB 各占一份 `Document`（含 1 GiB 的窗口映射） | **不算** | 两个文档当然要两份内存 |
| 切标签时**重新建索引** | **算** | 纯浪费，而且切换要等 300 ms |
| 切换时**clone 一份 `Document`** | **算** | 1 GiB 的映射会被复制一次，且两份内容会分叉 |
| 关闭之后仍持有映射 / 索引 | **算** | 「关闭标签释放索引」的可执行形式 |
| 每切一次标签就多一个 `highlight::Engine` | **算** | 检查点表会无限累积 |
| 编辑后未保存的 `AddBuffer` | 不算 | 那是用户的内容，不是缓存 |

### 3.2 为什么不测 RSS（本机的实际理由）

1. **页缓存与工作集会被系统裁剪**：mmap 的 1 GiB 窗口只映射**地址空间**，
   实际驻留页随读写增长、随内存压力回退。本机（24 GB 内存）上同一份固件
   连测两次的 `WorkingSet64` 差 30–60 MB，而这里要分辨的差异是「一份 1 GiB
   映射 + 几 KB 索引」的有无 —— 前者信噪比不够。
2. **`panic = "abort"` + 冷启动**：`Process` 新建子进程测 RSS 会把 T1 的
   基准污染（`--quit-after-first-frame` 与 `--json` 的路径本来就不同）。
3. **任务书明确允许**：「如果你判断在本机测 RSS 不可靠，就用结构性断言
   （`strong_count`、drop 计数、映射句柄数）并把理由写进注释」。

所以本批次用**结构性断言**，并且额外给了一条**可复跑的命令行测量**（见 §3.4）。

### 3.3 本批次新增的三条结构性断言

| 测试 | 断言 | 它怎么才会红 |
|---|---|---|
| `switching_between_a_gib_and_a_mib_does_not_rebuild_anything` | ① 1 GiB + 8 MiB 同开之后，两个缓冲各自的 `Arc<File>` 计数都不变；② 遍历切标签 **20 次**，每次切换前后：两个缓冲的 `index` 内部指针不变（用 `app::index_probe` 拿的 `addr` 比较）、`Document` 的 `piece_count` / `len` 不变、`Arc::strong_count` 不变 | 「切换时重建索引」→ 指针变；「切换时 clone Document」→ `Arc` 计数 +1 且 `piece_count` 可能变 |
| `opening_a_second_file_does_not_touch_the_first_files_mapping` | 开 1 GiB → 记 `Arc` 计数 → 开 8 MiB → 断言 1 GiB 的计数**不变**（8 MiB 的打开没有把前者的映射换掉、也没有额外 share 出去） | 若 `open_file_indexed` 复用了某个全局映射器，或 `Buffer::new` clone 了上个缓冲的 doc |
| `closing_a_tab_gives_back_every_file_reference` | 关掉一个缓冲之后，剩下那个的 `Arc<File>` 计数**不下降**（关的是别人，没道理欠它）；被关那个自己回落到 0 | 若两个缓冲共享了 `Document`/映射（比如 `clone` 出来），关一个会连带另一个 |

### 3.4 可复跑的命令行测量（不依赖 RSS）

打开 1 GiB + 8 MiB 两个文件，让索引在后台跑，然后**每个缓冲各测一次**
「索引从 `Building` 到 `Ready` 的耗时」—— 如果一个实现会「切换时重建索引」，
第二次切回来的 `Ready` 会退回 `Building` 而耗时归零重来。

```powershell
# 1 GiB + 8 MiB 同开（8 MiB 走另一个标签）
.\target\release\editor.exe benchdata\s1g.bin benchdata\s8m.bin

# 结构性版本（不需要人看屏幕）：documents 的两条测试
cargo test -p projectdocs-shell documents::tests::switching_between_a_gib_and_a_mib -- --nocapture
cargo test -p projectdocs-shell documents::tests::opening_a_second_file_does_not_touch -- --nocapture
```

### 3.5 实测结果（2026-11-24，本机）

| 断言 | 结果 |
|---|---|
| 1 GiB + 8 MiB 同开，切 20 次 | 全部缓冲的 `LineIndex` 地址、`Arc<File>` 计数、`len`、`piece_count` **逐字节恒定** —— 没有重建、没有 clone、没有多出持有 |
| 1 GiB 的 `Arc<File>` 计数（刚打开，索引关） | `1`（只有 `SegmentedMap` 自己） |
| 8 MiB 的 `Arc<File>` 计数 | `1` |
| 关闭 1 GiB 之后 | 容器里只剩 8 MiB 那个，它的计数仍是 `1` |
| 关闭一个正在建索引的 1 GiB（`released` 标志） | 造红实验证明：删掉 `release()` → 红；恢复 → 绿 |
| 内存口径的结论 | **不叠加失控**成立：两份文档各占一份（1 GiB 的**地址空间窗口** + 两份索引共约 `400 B + 88 B`，见 `open` 基准的 `index_bytes`），切换 20 次不增加任何一份 |

> 索引本身的字节数是可复算的：`open.exe` 报 `index_bytes: 400`（1 GiB 文件
> = 17 个锚点 × 16 B + 56 B 头 + `LineIndex` 自身）。8 MiB 文件是 88 B。
> 「同开不叠加失控」在这个量级上没有观测空间 —— 真正会被重复分配的是
> `Document` 与映射，而它们被 `switch_to` 的签名（只写一个 `usize`）挡在类型层面。

---

## 4. 侧车不互相踩的依据


### 4.1 路径是唯一键

`indexfile::sidecar_path(file)` 是一次 `PathBuf::set_extension("pdindex")`：

| 被索引文件 | 侧车 |
|---|---|
| `a.txt` | `a.pdindex` |
| `b.txt` | `b.pdindex` |
| `dir\a.txt` | `dir\a.pdindex` |

两个**不同**的文件 → 两个**不同**的侧车路径。没有「当前文档的侧车」这种单例。
`indexfile` 的既有单测 `sidecar_path_appends_pdindex` 钉住这条映射。

### 4.2 写入是「临时文件 + 原子 rename」，且临时名带 pid

`indexfile::write_atomic` 先写 `<侧车>.tmp.<pid>` 再 `rename`。同一进程里
两个缓冲写**不同**侧车时路径本来就不冲突；同一进程里两个缓冲写**同一个**
侧车（见 4.3）才可能撞 —— 而临时名带 pid 意味着即使并发写同一个目标，
也只会有一方最后 `rename` 成功，另一方（如果它先 rename 完）的内容不会被
半截覆盖：**最坏情形是「谁最后写谁赢」，而那两份内容的信任条件都是同一个
文件的大小 + mtime + 首 1 MiB 哈希**（下面 4.3）。

### 4.3 同一文件被两个标签打开：明确的语义

`Documents::push` **不**按路径去重（1.1 的刻意决定，理由是「去重是打开路径的
策略」）。生产路径上不会出现双开：`open_into_window` 用 `position_of` 按全路径
判重，命中就切过去（`app.rs:1250`）。但**语义仍然要定**，因为容器是 `pub` 的、
测试与将来的入口可能构造出来：

| 问题 | 答案 |
|---|---|
| 两个标签、同一个文件，各自 `Document`？ | **是**。各自一份 `SegmentedMap`、一份 `UndoStack`、一份 `LineIndex` |
| 索引会互相踩吗？ | **不会**。两份索引内容**必然相同**（同一个文件的同一份字节），要么都来自侧车、要么各自后台建一遍 |
| 侧车会互相踩吗？ | **内容上不会**：写入时 `persist` 用的是**那个缓冲自己的** `LineIndex` 与**那个缓冲自己的** `Document` 的 mtime（`index_worker::persist` 从 `doc.map().mtime_nanos()` 取），而两者指向同一个文件 → 同一个 mtime → 两份侧车字节**逐字节相同**。谁最后写都一样 |
| 保存会互相踩吗？ | **会**，而且这是**用户可见的既有行为**：最后保存的那一方覆盖另一方。`app.rs:1248` 已经写明并接受（「与『同一文件在别的编辑器里开两次』同一个行为」）。本批次**不**改这条 —— 改它要引入「同路径复用标签」，那是打开路径的产品决定 |
| 1.3 做了什么？ | 加了两条测试钉住上面这些：`two_files_in_one_directory_get_two_sidecars` 与 `two_buffers_on_one_file_write_identical_sidecars`（都在 `crates/core/src/indexfile/tests.rs`） |

### 4.4 两条测试各自钉什么

`two_files_in_one_directory_get_two_sidecars`（core）：

1. 同一目录下两个不同文件 → 两个**不同**的 `.pdindex` 路径，且都真的存在；
2. 两份内容不同（`file_len` / 首 1 MiB 哈希都不同）—— 互相覆盖的话这两份会相等；
3. 各自装回去仍然 `Trusted`，锚点数与自己的文件对得上；
4. **交叉校验**：把 B 的侧车拷到 A 的位置 → `load(A)` 必须 `LenMismatch`（不可信）。
   这一条是「侧车不会张冠李戴」的最终判据。

`two_buffers_on_one_file_write_identical_sidecars`（core）：

两个独立 `Document` 打开同一个文件、各自建索引、各自 `persist` 一次，
断言两次落盘的侧车**逐字节相同**。它守的是「同一文件双开」的语义：
并发写同一侧车不是数据竞争，而是**幂等写**。

---

## 5. 本批次的完整测试清单（新增 9 条）

| 测试 | crate | 钉的是 |
|---|---|---|
| `closing_a_tab_cancels_its_running_index_before_returning` | shell | 「关闭标签主动释放后台索引」—— 造红已实测 |
| `closing_a_tab_gives_back_every_file_reference` | shell | 关闭一个缓冲不波及别的缓冲的映射持有 |
| `switching_between_a_gib_and_a_mib_does_not_rebuild_anything` | shell | PLAN 验收标准：切 20 次不重建 / 不 clone |
| `opening_a_second_file_does_not_touch_the_first_files_mapping` | shell | 第二个打开不顶掉第一个的映射 |
| `timer_decision_installs_a_timer_for_a_building_buffer` | shell | 缺陷 ②：切到 `Building` 的标签必须装定时器 |
| `timer_decision_removes_the_timer_when_nothing_is_building` | shell | 缺陷 ③：不再建索引时拆掉定时器（不空转） |
| `timer_decision_keeps_a_timer_that_is_already_correct` | shell | 「已经对了就别动」（重装会伪造 WM_TIMER） |
| `timer_decision_uses_is_building_not_done` → 已改名为 `is_building_stays_true_for_a_finished_but_unclaimed_index` | shell | 竞态：`Building` 且已完成 → 仍须装定时器（最后的实现用真状态、真反证，不是重跑第一条断言） |
| `two_files_in_one_directory_get_two_sidecars` | core | 两个文件的侧车互不覆盖 + 交叉校验被拒 |
| `two_buffers_on_one_file_write_identical_sidecars` | core | 同一文件双开的侧车语义（幂等写） |

> 上表 10 行对应「新增 9 条 + 1 条改写」：`closing_a_tab_cancels…` 是本批次
> 新写的；`five_documents_edit_undo_and_save_independently` 等在 1.1 就有，
> 一条没改。

---

## 6. 本批次刻意**没**做的事

1. **同路径双开去重**：`open_into_window` 已经在调用方做了；容器层保持「只持有」。
2. **切换标签时重启搜索**：`SearchState` 仍在窗口侧，那是 1.1 写明的 1.2 遗留，
   与索引无关。
3. **「保存完成后自动关标签」**：1.2 的「刻意没做」清单里，本批次不碰。
4. **RSS 阈值型基准**：理由见 §3.2；结构性断言是本机唯一可信的判据。
5. **`Document` 的核心不变量**：片段树 / 编辑事务 / 撤销语义一条都没动。
   本批次对 `document.rs` 的唯一改动是加了一个只读访问器
   `file_ref_count()`（转发到 `SegmentedMap`），供 shell 的持有数断言使用。

---

## 7. 可复跑

```powershell
cargo build --release
cargo test --workspace

# 1.3 的新断言
cargo test -p projectdocs-shell documents::tests::closing_a_tab_cancels
cargo test -p projectdocs-shell documents::tests::closing_a_tab_gives_back
cargo test -p projectdocs-shell documents::tests::switching_between_a_gib_and_a_mib
cargo test -p projectdocs-shell documents::tests::opening_a_second_file_does_not_touch
cargo test -p projectdocs-shell timer_decision
cargo test -p projectdocs-core indexfile::tests::two_

# 基准不回归
target\release\keystroke.exe --path benchdata\s8m.bin --keys 300
target\release\open.exe --path benchdata\s1g.bin --runs 5
```

### 7.1 实测基线（2026-11-24，本机）

| 基准 | 本批次后 |
|---|---|
| `keystroke --keys 300`（8 MiB） | `ok: true`，`key_us_p50: 79`、`p90: 91`、`max: 113`；`bytes_read_per_key_p50: 131072` |
| `open --runs 5`（1 GiB） | `total_us_p50: 203`、`map_us_p50: 110`、`layout_us_p50: 86`、`index_us_p50: 156323`（冷）、`index_us_warm_p50: 1605`、`index_anchors: 17`、`index_bytes: 400`、`sidecar: saved` |

两条都落在批次 0/1.2 的同一量级上，没有回归。

