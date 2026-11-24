# 阶段三 · 批次 0（开工包）成果 —— 实测记录

> **这份文档是成果，不是计划。** 计划见同目录的 [PLAN.md](PLAN.md)（批次 0 的定义在第 2 节）。
> 阶段一/二的实测见 [../phase-1/RESULTS.md](../phase-1/RESULTS.md) 与
> [../phase-2/RESULTS.md](../phase-2/RESULTS.md)。
>
> 完成时间：2026-11-24。基线提交 `f1bfca2`（866 测试）→ 本批结束时 **962 测试**，
> 零失败、零警告。

---

## 0. 一句话

**批次 0 的六项全部交付，`-Verify` 的搜索项第一次真正可信，T3 第一次有真数字 ——
而那个真数字是「超预算」，据此定位到一个此前完全不知道的启动缺陷。**

PLAN §2 的开工包目的写的是「让验收体系可信」。结果比预期多出一件：**T3 打点
本身发现了产品的一个真问题**（首帧之后、可输入之前有约 1 ms/MB 的阻塞），
这是打点这件事的直接回报。

---

## 1. 六项交付一览

| # | 任务 | 提交 | 状态 |
|---|---|---|---|
| 0.1 | 修 `search` 基准的假断言 | `4d64cd2` | ✅ 已证明会红 |
| 0.2 | `Tab` 键插入缩进 / `Shift+Tab` 反缩进 | `7d4823a` | ✅ 四种模式各自明确 |
| 0.3 | Markdown 粗体 / 斜体 | `6c29166` | ✅ `Context` 仍是 1 字节 |
| 0.4 | 5 套主题 + 热切换 | `9d8a9df` | ✅ 11 个 `const` 改运行时取值 |
| 0.5 | 选区范围内搜索 | `6400a81` + `ca19f93` | ✅ 逻辑层 + UI 接线 + 3 个契约冲突收干净 |
| 0.6 | T3 打点（冷启动 → 可输入） | `9dcc900` | ✅ 有真数字（**超预算**，见 §3） |

另有两项随批次一并入库：

| # | 内容 | 提交 |
|---|---|---|
| — | 双击启动不再是闪退（无标题文档 + 内嵌 Windows 资源） | `a0b2b50` |
| — | 阶段三（上）计划 | `4a7c0d9` |

---

## 2. 0.1：那条静默通过的假断言，为什么是假的

**原状**：`run.ps1 -Verify` 的搜索项是

```powershell
@{ n = 'search'; a = @('--path', $s1g, '--pattern', 'needle', '--mode', 'first');
   what = 'NFR-1.7：1 GiB 首结果 ≤ 1 s（或明确无命中）' }
```

`benchdata/s1g.bin` 由 `gen.exe` 生成，填充串只有
`abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ` 的循环 ——
**`needle` 在那个字母表里永远不出现**。于是这个基准每轮都走「明确无命中」分支、
退出 0。`（或明确无命中）` 那半句话就是假断言的藏身处：一个永远不测「命中」的命中测试。

更糟的是 `search.rs` 的模块文档当时写着「默认值 `needle` **保证至少有一处**」——
**那是错的**，并且正是这句错误文档让假断言活了下来。

### 造红 → 变绿（本项的核心证据）

造红，`--expect-hit` 对必然无命中的串：

```text
$ target\release\search.exe --path benchdata\s1g.bin --pattern zzqqxxjj --mode first --expect-hit
{"probe":"search","mode":"first","pattern":"zzqqxxjj",...,"first_hit_us":null,
 "complete_us":1107187,"bytes_scanned":1073756146,"hits":0,...,"expect_hit":true,"ok":false}
exit=1
search: 期望命中但未命中 —— 模式 "zzqqxxjj" 在 benchdata\s1g.bin 里扫完 1073756146 字节一处都没有
        （--expect-hit 已给，所以这判定为失败；若本来就想测无命中，去掉 --expect-hit）
```

变绿，换成填充串里真的会出现的 `abcdefghij`：

```text
$ target\release\search.exe --path benchdata\s1g.bin --pattern abcdefghij --mode first --expect-hit
{"probe":"search","mode":"first","pattern":"abcdefghij",...,"first_hit_us":4605,
 "bytes_scanned":1048585,"hits":1,...,"expect_hit":true,"ok":true}
exit=0
```

**1 GiB 首结果 1.6–4.6 ms，只扫 1,048,585 B 就停** —— 离 1 s 预算约 200 倍余量。

`-Bench` 里那几行保留 `needle` 是**故意的**（测「无命中的代价」），并加了注释说明
它与 `-Verify` 的口径不同。两者不再是同一个陷阱。

---

## 3. 0.6：T3 的真实数字，以及它挖出来的缺陷

### 3.1 T3 的定义（唯一口径来源：`crates/shell/src/main.rs` 的 `TRACE_INPUT_READY`）

```text
T3 = proc_start → 「可输入」
```

四条判据**同时**成立：① 窗口已创建并显示；② 首帧已绘制并提交；③ 按键路径已建立
（`WindowRun.editing` 是 `Some`）；④ 启动路径上再无阻塞性工作（控制流到达消息循环
之前那一行，接下来只剩 `GetMessageW` 等键盘）。

**不含**：进程创建 → `main` 第一行（约 10–15 ms，子进程测不到，所以
`T3 真值 ≈ t3_us + 进程创建开销`）、人的反应时间、第一次按键的处理与派发耗时。

### 3.2 打点位置改了三版，每一版都被实测否定

| 版本 | 位置 | 结果 |
|---|---|---|
| ① | 消息泵第一条回调（消息已派发完） | ~1000 ms —— 首条 `WM_DWMCOMPOSITIONCHANGED` 的**派发本身**要 1 s，虚高 25 倍 |
| ② | 进循环前、诊断报告之后 | 仍 ~1000 ms —— `--startuptime` 的人读报告输出本身要约 1 s |
| ③ | **进循环前、任何诊断输出之前** | 干净（`run_window` 返回到打点只差 1.4 ms） |

教训写在代码注释里：**把测量开销算进被测量里，是这类基准最容易犯、也最不该犯的错误。**

### 3.3 实测（2026-11-24，各 20 次独立子进程，1 GiB）

| 量 | layer | min | p50 | p90 |
|---|---|---|---|---|
| T1 | eager | 39.4 ms | 51.6 ms | 66.3 ms |
| T1 | lazy | 46.3 ms | 54.5 ms | 62.0 ms |
| **T3** | eager | **1016 ms** | **1055 ms** | 1098 ms |
| **T3** | lazy | 1024 ms | 1049 ms | 1104 ms |

T1 无回归（基线 p50 44–53 ms、min 35.7–38.8 ms，见 SPEC §3.1）。

### 3.4 超预算约 9 倍 —— 阈值未放宽

NFR-1.2 的预算是 **≤ 120 ms**。实测 p50 **1055 ms**。**没有下调目标、没有改口径**，
SPEC 第 39 行与第 163 行如实写「超预算」。

### 3.5 归因：第一版是错的，第二版才对

首版提交（`9dcc900`）把 1 秒归因为「`finalize_t1` 的首帧收尾重绘」。**这是错的**，
实测 `finalize_t1` 整体仅 **5.7 ms**（`set_content` 18 µs + `InvalidateRect` 306 µs +
`UpdateWindow` 5.3 ms）。同一个 `draw_frame` 第二次画比首帧（9.9 ms）快，完全合理。

用文件大小做梯度实测后，真相是：

| 文件 | T3（首帧之后的部分） |
|---|---|
| 空文件 | ~1.7 ms |
| 8 MiB | ~13 ms |
| 100 MiB | ~121 ms |
| **1 GiB** | **~1233 ms** |

**≈ 1 ms/MB，近乎完美线性。** 并且：

- 全部发生在 `first_frame_committed` **之后**；
- `--no-index` **不能**消除它；
- 装 / 不装索引定时器（`Timer::every`）也不影响；
- 侧车命中与否也不影响。

**确切的代码位置尚未定位。** 已确认的边界是：它不在 `finalize_t1` 里、不在
`main` 的显式代码里（`run_window` 返回到打点只有 53–89 µs）、不在索引路径上。
这是本批次留下的一条**已知未定位缺陷**，见 §6。

---

## 4. 0.3：`Context` 的 1 字节是怎么保住的

`Context` 是 `#[repr(transparent)]` 的 `u8`，`LineState` 的 O(1) 比较全靠它。
强调需要新信息，位布局是：

```text
bit7..6 = 强调（00 无 / 01 粗 / 10 斜 / 11 粗斜）
bit5..0 = 上下文编号
```

现有 32 份语言定义里**最大编号 = 2**，余量 21 倍，由单测
`no_definition_uses_more_context_indices_than_the_mask_allows` 遍历
`ALL_DEFINITIONS` 断言（不是靠注释）。1 字节由**编译期**
`const _: () = assert!(...)` 钉住 —— 因为它防的是「给 `Context` 加字段」那种
功能全对、测试全绿、但检查点变重、`==` 退化成两次比较的改动。

### 一个必须记下来的判断失误（我犯的）

我曾建议「强调应该靠字形区分，所以颜色可以相同，断言应放宽」。**这是错的**：
`view.rs:221` 只有一支 `lfWeight: 400` 的字体，**颜色是当前唯一的可见载体**。
同色 = 粗体在屏幕上一个像素都不差 = 需求没做。

最终给了三个真正不同的色（`Bold #E8C07A` / `Italic #DA9FB4` / `BoldItalic #C7A0F0`），
所有既有断言**原封不动通过**。真正的字形渲染（`FW_BOLD` + `lfItalic`，且必须保证
列宽不变）列为后续项，并由 `crates/shell/src/emphasis_draw.rs` 里那条
`emphasis_is_told_by_colour_only` 守住 —— 谁做了字形，那条会先红。

---

## 5. 0.5：一个我批错的分割，以及它的代价

我把 0.5 批成了「逻辑层」与「UI 接线」两条提交。**这个分割是错的**：逻辑层提交
（`6400a81`）把 `search_panel::Action::ToggleSelection` 枚举变体放进了库，却把
`app.rs` 的匹配臂留给后面 —— 于是 **`HEAD` 一度是编译不过的**（`E0004`）。

补救过程又暴露了两个问题：

1. **三个契约冲突**（`ca19f93` 收干净）：`status()` 的错误短路吞掉了范围注记；
   标题里 `[仅选区→全文]` 必然包含 `[仅选区]`，使旧断言**逻辑上无解**；
   测试向 `as_bytes()` 要了 `source_bytes()` 的语义。三条都写清了「为什么新期望是对的」。
2. **一次提交串台**：共享索引下两个 agent 同时 `git add`，`89fb3bb` 带着 fix 的标题
   装了多主题的 6 个文件；随后的 `--amend` 又把真正的 fix 提交 `10d9ecd` 变成了孤儿。
   我用 `git cherry-pick -n` 原样恢复，`git diff 10d9ecd ca19f93` 证明确实逐字节相同。

**教训**：不要把「让树能编译的一部分」和「让它能用的一部分」分到两条提交里。

---

## 6. 本批次遗留（明确、可追踪）

| # | 项 | 性质 | 建议 |
|---|---|---|---|
| L1 | **T3 超预算（~1 ms/MB，首帧之后）** | 已知**未定位**缺陷。边界已确定：不在 `finalize_t1`、不在 `main`、不在索引路径 | 单列一个小任务定位（下一步：在 `run_window` 内部逐语句插桩，或用 ETW/xperf 看线程栈） |
| L2 | 回车后的自动缩进（FR-2.6 后半句） | 0.2 明确未做 | 随「智能编辑」一起 |
| L3 | 粗体 / 斜体的真实字形渲染 | 0.3 明确未做；当前靠颜色 | 需保证列宽不变（`crates/text` 的宽度计算不能分叉） |
| L4 | 下划线强调（`__x__` / `_x_`）、转义星号 `\*` | 0.3 明确未做 | 与标识符下划线无法在结构色这一档区分 |
| L5 | FR-4.4 后半句「导入标准格式主题」 | 0.4 明确未做 | 要解析 `.json` tokenColors / `.tmTheme` |
| L6 | 逐套主题的视觉验收 | 0.4 只做了单测（本会话无法看屏幕） | 需要人看一遍 5 套的对比度 |
| L7 | 多行块缩进 / 制表位吸附 | 0.2 明确未做 | — |

---

## 7. 流程教训（并行 agent 的代价）

本批次用 5 个 agent 并行改**同一个非隔离工作区**。结果是：

- **一次工作完全丢失**：0.6 的首版 4 个文件被并行操作抹掉，`git fsck` 扫遍全部
  dangling 对象也无法恢复，只能重做。
- **三次部分丢失**：0.1 的 `search.rs`、0.2 的 `app.rs`/`editor.rs`（4 次）、
  0.5 的修复提交，都被整文件覆写或索引重建抹掉。
- **两次孤儿提交 / 串台**：`89fb3bb`、`10d9ecd`。

**可用的纪律（已验证有效）**：

1. **每完成一个文件立刻 `git add <该文件>`** —— 暂存区是这个共享工作区里唯一的快照。
   `indent.rs`（350 行）与 `indent/tests.rs`（247 行）就是靠这条活下来的。
2. **永远不要 `git add -A`** —— 显式列路径，提交前 `git diff --cached --stat` 逐条核。
3. **永远不要 `git commit --amend` / `git reset --hard`** —— 在无锁共享工作区里，
   它们会重建索引/清空别人未暂存的改动。
4. **不要用整文件 `write` 覆盖别人的文件** —— 用 `edit` 定点改。

**根因是调度**：应该按文件所有权分区、或直接用 `git worktree` 给每个 agent 一个隔离
工作区。这条写在这里，供阶段三后续批次参考。

---

## 8. 可复跑

```powershell
.\run.ps1 -Verify        # 零警告 + 962 测试 + 7 项基准硬断言（搜索项第一次真的会红）

# 0.1 的造红 / 变绿
target\release\search.exe --path benchdata\s1g.bin --pattern zzqqxxjj --mode first --expect-hit   # exit 1
target\release\search.exe --path benchdata\s1g.bin --pattern abcdefghij --mode first --expect-hit # exit 0

# 0.6 的 T3
target\release\startup.exe --path benchdata\s1g.bin --runs 20 --layer eager --probe t3
target\release\startup.exe --path benchdata\s1g.bin --runs 20 --layer lazy  --probe t3
```

---

## 附：依据索引

| 内容 | 位置 |
|---|---|
| 批次 0 的任务定义 | [PLAN.md §2](PLAN.md#2-批次-0开工包第-1-周) |
| 0.4 的隐藏成本（`view.rs` 11 个 const） | [PLAN.md §2 的「0.4 的隐藏成本」](PLAN.md#04-的隐藏成本清单没提) |
| 验收节奏与每批必须新增的硬断言 | [PLAN.md §8](PLAN.md#8-验收节奏) |
| NFR-1.2 的预算与归因 | [SPEC.md §3.1](../../SPEC.md#31-性能指标) |
| `Tab` 键的原状 | `crates/shell/src/app.rs` 的 `key_ops` |
| `Context` 的 1 字节约束 | `crates/highlight/src/syntax.rs` |
| 主题分层（`UiColours` 在 shell） | `crates/shell/src/theme.rs` 的模块文档 |
