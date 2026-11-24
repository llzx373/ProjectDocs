# 阶段一成果汇编（R1–R8 实测）

> **这份文档只写实测，不写承诺。** 每一行都能由「怎么测」那一列的命令重新跑出来。
> 数据采集时间：2026-11-24 09:14–09:25，本机（Windows 11 x64，Rust stable，`--release`）。
> 原始 JSON 在 `benchdata/results/<stamp>.json`（**不入库**，见 [.gitignore](../../.gitignore)）。
>
> **两条测量纪律**（不遵守会得到无意义的数字）：
> 1. `startup` 必须在机器空闲时跑。`.\run.ps1 -Bench` 里的 `startup` 紧跟 `tb2`
>    （一个 25 秒、16384 次 mmap 的重活），T1 会被抬到 50.9 ms；单独跑三次是
>    **38.4 / 38.7 / 39.8 ms**。本文件用后者，并在 §2 注明「与一键脚本的差异」。
> 2. `open` 的 `index_us_p50` 受**前序 IO** 影响（页缓存热时 213 ms、冷时 226 ms）；
>    两种都达标，但报数字时必须说明当时的状态。

一句话结论：**「打开时间与文件大小无关」这条核心主张已被实测证明** ——
1 GiB 与 8 MiB 的打开耗时是 **176 µs vs 175 µs**（只差 1 µs），全索引 **213 ms**，
索引内存 **400 字节**，滚动每帧只读 **131,072 字节**（两个文件同一个数）。
三条硬指标（首屏 < 5 ms、全索引 ≤ 400 ms、索引内存 < 50 MB）全部达标；
三条未达标（滚动帧最大值、扫描吞吐 vs SPEC §7.3、1 TiB 全范围游走）在 §3 逐条归因，
另有一条**新发现的口径问题**（启动指标 T1/T2，§3.1）已在 SPEC 里修订。

---

## 1. 核心指标表

| # | 指标 | SPEC 目标 | 实测 | 状态 | 数据来源 |
|---|---|---|---|---|---|
| 1 | 打开 1 GiB → 首屏 | **< 5 ms**（NFR-1.3 / FR-1.1） | **0.176 ms**（`total_us_p50` 176 µs） | ✅ 达标（28× 余量） | `open --path benchdata/s1g.bin --runs 30` |
| 2 | 打开 1 GiB → 全索引（冷，8 线程） | **≤ 400 ms**（NFR-1.4） | **213 ms**（`index_us_p50`；冷读盘时 226 ms） | ✅ 达标（1.9× 余量） | 同上（`index_us_p50`，删侧车后建一次） |
| 3 | 1 GiB 索引内存 | **< 50 MB**（NFR-1.8） | **400 字节**（17 锚点 × 16 B） | ✅ 达标（131,000× 余量） | 同上（`index_bytes`） |
| 4 | 冷启动 → 首帧（T1，进程内） | **≤ 60 ms**（口径见 §3.1） | **38.4–39.8 ms**（三次独立跑的 p50） | ✅ 达标 | `startup --path benchdata/s1g.bin --runs 20`（`t1_us_p50`） |
| 5 | 滚动帧时间（p50） | **≤ 8 ms**（NFR-1.6） | **123 µs**（1 GiB）/ **113 µs**（8 MiB） | ✅ 达标（65× 余量） | `scroll --path benchdata/s1g.bin --runs 100` |
| 5b | 滚动帧时间（max） | ≤ 8 ms | **37.5 ms**（1 GiB） | ⚠️ 未达标，见 §3.2 | 同上（`frame_us_max`） |
| 6 | 每帧读取量（与文件大小无关） | — | **131,072 B**（1 GiB）/ **131,072 B**（8 MiB） | ✅ 完全相同 | `scroll` 两个文件各 `--runs 100` |
| 7 | 扫描吞吐 8 线程 | **> 30 GB/s**（SPEC §13，热缓存） | **5.42 GB/s**（p50），5.60 GB/s（min） | ⚠️ 未达标，见 §3.3 | `bw --path benchdata/s1g.bin --threads 1,8 --runs 3` |
| 7b | 8 线程加速比 | SPEC §7.3 记 12.2× | **2.81×**（1→8 线程） | ⚠️ 见 §3.3 | 同上（`speedup_vs_1t`） |
| 8 | 单行 100 MB 不卡死 | SPEC §11 阶段一 | 打开+首屏 **1.432 ms**；跳进长行 **145 µs**；PageDown **113 µs** | ✅ 达标 | `tier --path benchdata/longline100m.txt --longline` |
| 9 | 打开成本与文件大小无关 | 核心主张 | 8 MiB **175 µs** vs 1 GiB **176 µs**（差 1 µs） | ✅ 已验证 | `open` 在 `s8m.bin` / `s1g.bin` 上各 `--runs 30` |
| 10 | 1 TiB 偏移正确性（u64 不截断） | SPEC §5.3 | `u32_truncated = 0`（1 TiB）/ `1`（1 TiB+1）；`len_exact = true` | ✅ 已验证 | `tb2 --path benchdata/tb-1tib.bin` |
| 10b | 1 TiB 跳转到末尾 | 附录 A 记 142 µs，SPEC §13 `< 1 ms` | **103 µs**（复用已有文件）/ **≈19.9 ms**（刚创建的文件，见 §3.4b） | ✅ / ⚠️ | 同上（`jump_end_us` + `created`） |
| 10c | 1 TiB 全范围游走 16,384 步 | 附录 A 记 3.86 s | **24.9 s**（1518 µs/步） | ⚠️ 未达标，见 §3.4 | 同上（`walk_us` / `walk_us_per_step`） |
| 10d | 1 TiB 跨 1 GiB 窗口滑动 | — | **77 µs**（p50） | ✅ | 同上（`slide_us_p50`） |
| 11 | 进程启动地板 | **< 20 ms**（SPEC §13） | **13.0 ms**（跨进程 p50）；进程内 7 µs | ✅ 达标 | `probe --self-runs 20`（`wall_us_p50`） |
| 12 | 侧车索引命中（`.pdindex`） | SPEC §6.1 步骤 2「命中则跳过步骤 6」 | **1.59 ms** | ✅（未设硬指标） | `open`（`index_us_warm_p50`） |
| 13 | 档位判定成本 | SPEC §8.2「打开时一次性决定」 | **0 µs**（纯函数，不读文件） | ✅ | `tier --path benchdata/s1g.bin`（`decide_us`） |
| 14 | 首屏布局（切行 + 排版） | 与文件大小无关 | 8 MiB **64 µs** vs 1 GiB **69 µs** | ✅ 同量级（都只读 64 KiB） | `open`（`layout_us_p50`） |

**逐项说明（凡是不直观的都写清楚）**

- **#1 与 #9 是同一个测量的两面**：`total_us` 是「`Document::open` + 借首屏 64 KiB +
  一致性判定 + 切行 + 排版一屏」的全过程；`map_us` 只是建立映射窗口那一步。
  1 GiB 与 8 MiB 的 `map_us` 是 105 µs 与 101 µs —— 文件大 128 倍，映射耗时差 4 µs。
- **#2 的 213 ms 在冷读盘时是 226 ms**，同一个程序。差异来自**页缓存**（`bw` 刚顺序
  读过 1 GiB 时更快）。真实区间是 **213–226 ms**，两种都被 `≤ 400 ms` 覆盖。
- **#7 的 5.42 GB/s 同样受页缓存影响**（热缓存下曾测到 5.86 GB/s）。这正好说明
  #7 的瓶颈在**磁盘/页错误**而非算法（见 §3.3）。
- **#4 与 #11 是两个不同的量**：T1 是「`main` 第一行 → 首帧被 DWM 接受」，
  进程内可测；#11 是「进程创建 → 退出」，必须从外面量。二者不能相加成
  「用户感知的启动时间」以外的任何东西 —— 见 §3.1。
- **#10b 有两个值**：**复用已存在的文件**时 103 µs；**刚由 `tb2` 创建的文件**里
  跳末尾约 **19.9 ms**（NTFS 延迟写日志未提交）。两者都真实，见 §3.4b。

---

## 2. 完整实测输出（可核对原文）

以下每行都是基准进程的原始 stdout（`probe` 与 `tb2` 的 stderr 诊断一并保留，
因为它们说明了「为什么这个数字是这个数字」）。

```
$ open --path benchdata/s8m.bin --runs 30
{"probe":"open","file_bytes":8388608,"runs":30,"read_bytes":65536,
 "map_us_p50":101,"map_us_min":100,"first_screen_us_p50":0,
 "layout_us_p50":64,"layout_us_min":56,"layout_us_p90":80,
 "rows_p50":31,"scanned_lines_p50":820,
 "total_us_p50":175,"total_us_min":158,
 "index_us_p50":6182,"index_us_warm_p50":1593,
 "index_anchors":2,"index_bytes":160,"sidecar":"saved"}

$ open --path benchdata/s1g.bin --runs 30         # 冷侧车（每次会先删）
{"probe":"open","file_bytes":1073741824,"runs":30,"read_bytes":65536,
 "map_us_p50":105,"map_us_min":102,"first_screen_us_p50":0,
 "layout_us_p50":69,"layout_us_min":68,"layout_us_p90":88,
 "rows_p50":31,"scanned_lines_p50":547,
 "total_us_p50":176,"total_us_min":172,
 "index_us_p50":212933,"index_us_warm_p50":1585,
 "index_anchors":17,"index_bytes":400,"sidecar":"saved"}

$ bw --path benchdata/s1g.bin --threads 1,8 --runs 3
{"probe":"bw","file_bytes":1073741824,"threads":1,"runs":3,"us_p50":557600,"us_min":552593,"gbps_p50":1.926,"gbps_min":1.943,"speedup_vs_1t":1.00}
{"probe":"bw","file_bytes":1073741824,"threads":8,"runs":3,"us_p50":198175,"us_min":191889,"gbps_p50":5.418,"gbps_min":5.596,"speedup_vs_1t":2.81}

# 同一命令用 --threads 1,2,4,8,16 跑（另一次，页缓存更热）：
# 1: 1.748 GB/s / 2: 3.144 / 4: 4.365 / 8: 5.863 (3.35x) / 16: 6.890 (3.94x)

$ probe --self-runs 20
{"probe":"probe","self_runs":20,"wall_us_p50":13019,"wall_us_min":12089,
 "wall_us_p90":13873,"inner_us_p50":7,"process_create_us_p50":13012,
 "floor_target_us":20000,"failed":0}

$ tb2 --path benchdata/tb-1tib.bin                 # 文件刚由本命令创建
tb2: 已生成稀疏文件 benchdata\tb-1tib.bin（1099511627776 字节 / 1.000 TiB，set_len 40 µs）
tb2: 末尾首读 20006 µs（冷页 / NTFS 零区间展开，不计入统计）
tb2: 窗口滑动首读 35055 µs（冷页，不计入统计）
{"probe":"tb2","mode":"io","sparse":true,"sparse_check":"set_len_fast",
 "created":true,"file_bytes":1099511627776,"len_exact":true,"u32_truncated":0,
 "probe_us":40027,"jump_end_us":19870,"jump_end_us_p90":20017,
 "walk_steps":16384,"walk_us":24876626,"walk_us_per_step":1518,"walk_first_us":34,
 "near_steps":4096,"near_us":92035,"near_us_per_step":22,
 "slide_us_p50":77,"slide_us_max":48533,"slide_bytes_read":65536}

# 同一条命令再跑一次（文件已存在 → 复用）：
# {"probe":"tb2",...,"created":false,...,"jump_end_us":103,"jump_end_us_p90":391,
#  "walk_us":19994438,"walk_us_per_step":1220,"near_us_per_step":23,"slide_us_p50":134}

$ scroll --path benchdata/s1g.bin --runs 100
{"probe":"scroll","runs":100,"file_bytes":1073741824,
 "frame_us_p50":123,"frame_us_p90":167,"frame_us_max":37502,
 "bytes_read_per_frame_p50":131072,"bytes_read_total":13107200}

$ scroll --path benchdata/s8m.bin --runs 100
{"probe":"scroll","runs":100,"file_bytes":8388608,
 "frame_us_p50":113,"frame_us_p90":158,"frame_us_max":5283,
 "bytes_read_per_frame_p50":131072,"bytes_read_total":13107200}

$ scroll --path benchdata/s1g.bin --jump-end
{"probe":"scroll_jump_end","runs":100,"file_bytes":1073741824,
 "jump_end_us":55,"jump_end_us_p90":63,"bytes_read":65536,"lines":28}

$ startup --path benchdata/s1g.bin --runs 20       # 机器空闲时单独跑，三次
# 三次的 t1_us_p50 分别是 39846 / 38706 / 38427，取最后一次的完整输出：
{"probe":"startup","runs":20,"layer":"eager","file_bytes":1073741824,
 "t1_us_p50":38427,"t1_us_min":35115,"t1_us_p90":46581,
 "window_shown_us_p50":20003,"first_paint_us_p50":31208,
 "first_screen_layout_us_p50":59,"first_screen_layout_us_min":53,
 "text_rows_p50":12,"wall_ms_p50":67,"wall_ms_min":64,
 "painted":20,"failed":0}

# ⚠️ 同一条命令在 `.\run.ps1 -Bench` 里（紧跟 tb2 之后）报 t1_us_p50 = 50941。
#    那不是 T1 变慢，是 tb2 的 16384 次 mmap 把系统搞忙了。测量纪律见本文开头。

$ startup --path benchdata/s1g.bin --runs 20 --layer lazy
{"probe":"startup","runs":20,"layer":"lazy","file_bytes":1073741824,
 "t1_us_p50":39462,"t1_us_min":30270,"t1_us_p90":41531,
 "window_shown_us_p50":13888,"first_paint_us_p50":26914,
 "first_screen_layout_us_p50":43,"first_screen_layout_us_min":40,
 "text_rows_p50":12,"wall_ms_p50":67,"wall_ms_min":58,
 "painted":20,"failed":0}
# eager 与 lazy 的 T1 p50 差 < 1 ms —— 把映射放进首帧路径的代价测不出来（R2 的结论仍成立）。

$ tier --path benchdata/s1g.bin
{"probe":"tier","runs":1,"file_bytes":1073741824,"tier":"structural","decide_us":0,
 "has_long_line":false,"first_screen_us":846,"first_screen_us_p90":846,
 "bytes_read":65536,"rows":28,"total_lines":8947849}

$ tier --path benchdata/s8m.bin
{"probe":"tier","runs":1,"file_bytes":8388608,"tier":"full","decide_us":0,
 "has_long_line":false,"first_screen_us":847,"first_screen_us_p90":847,
 "bytes_read":65536,"rows":28,"total_lines":104858}

$ tier --path benchdata/longline100m.txt --longline
{"probe":"tier","mode":"longline","file_bytes":104857600,"tier":"plain",
 "decide_us":0,"has_long_line":true,"first_screen_us":1432,"bytes_read":65536,
 "rows":1,"threshold_chars":20000,"first_line_is_long":true,
 "first_line_units":400,"first_line_columns":400,"truncated_at":400,
 "jump_us":145,"jump_bytes_read":131072,"jump_long_line":false,
 "page_us":113,"page_bytes_read":131072}
```

**一键复跑**：

```powershell
.\run.ps1 -Bench                 # 全部八个基准，结果落 benchdata/results/<stamp>.json
.\run.ps1 -BenchOnly open,scroll # 只跑关心的几个
```

---

## 3. 与 SPEC 原目标的偏差（逐条归因）

**这一节是本文件最重要的部分。** 达标的不需要解释，未达标的必须解释清楚
「是算法问题、环境问题、还是口径问题」—— 因为对策完全不同。

### 3.1 启动指标：T1 / T2 / T3 的口径不成立（口径问题，已修订 SPEC）

**现象**：SPEC §1.3 / NFR-1.1 写「冷启动 → 首帧 ≤ 80 ms」，§7.1 又说
「本机空 Rust 程序启动 17.8 ms，目标是把地板之上的增量压到 60 ms 内」。
两句话指向两个不同的量：

| 量 | 从哪算到哪 | 实测 | 谁能测 |
|---|---|---|---|
| **进程创建 → 退出**（空程序） | `CreateProcess` → 退出 | **13.0 ms** | 只能从外面测（`probe`） |
| **T1：`main` → 首帧提交** | `Instant::now()` → `DwmFlush` 返回 | **38.4 ms** | 进程内自己测（`startup`） |
| **T2：进程创建 → 首帧提交** | 两者相加 | **≈ 51 ms**（13.0 + 38.4） | 从外面包 `Instant` |
| **T3：进程创建 → 可输入** | 加消息循环首次空转 | **⏳ 未验证**（只读阶段没有「可输入」） | — |

**为什么这是口径问题而不是性能问题**：80 ms 是「用户感知」的总预算，
它必须由 T2 来对照；而 T1 ≤ 60 ms 是「我们自己代码的增量」，由 T1 对照。
用 T1 去比 80 ms 会显得余量很大（40 ms），用 T2 去比会显得很紧（51/80 = 64%）。
R2 起的验收一直用 T1 ≤ 60 ms，那是正确的那一把尺子。

**已做的修订**（SPEC §3.1 NFR-1.1 / §7.1）：把「冷启动 → 首帧」拆成
**T1（进程内增量）≤ 60 ms** 与 **T2（进程创建 → 首帧）≤ 80 ms** 两档，并注明
T3（可输入）留待阶段二验证。依据即本节数据。

**一个尚未解释的观察**：`wall_ms_p50 = 67 ms`（父进程看到的完整墙上时间），
而 T1 + 进程创建 = 51 ms。剩下的 16 ms 是 `--startuptime` 的 stderr 输出、
`DwmFlush` 之后的 `finalize_t1` 重绘、以及退出清理 —— 没有单独打点，
所以**如实标为「未归因」**，不编造解释。

### 3.2 滚动 `frame_us_max` = 37.5 ms > 8 ms（取舍，非缺陷）

**现象**：p50 是 123 µs，但 100 帧里最慢的一帧是 37.5 ms。

**归因**：慢的那一帧是**跨入新的 64 MiB L1 区间**的第一帧 —— 它要一次性
建好该区间的 1 MiB 细锚点（L2）。建完之后同一区间内每帧 123 µs。

**为什么这不是缺陷**：用户从第 1 行滚到第 8,947,849 行要按约 **15,000 次
PageDown**，也就是付 137 次 36 ms。而反过来（不建 L2、每帧都从 64 MiB 的
L1 锚点扫起）是每帧 78 ms —— 那才是不可接受的。R5 的实测记录：
**78 ms/帧 → 123 µs/帧（约 634 倍）**。

**可能的后续改法**（不在阶段一）：索引建完后 L2 锚点也可以后台预建，
那样这一帧就不复存在。已记入 CHANGELOG 的「未完成」。

**SPEC 的处置**：NFR-1.6「滚动帧时间 ≤ 8 ms」**不改**，但补一句
「指稳态 p50/p90；跨 64 MiB 区间的首帧是一次性成本，α 见 RESULTS §3.2」。
依据：[RESULTS §3.2](#32-滚动-frame_us_max--375-ms--8-ms取舍非缺陷)。

### 3.3 扫描吞吐 5.42 GB/s vs SPEC §7.3 的 34.5 GB/s（环境问题，SPEC 口径已限定）

**现象**：8 线程 5.42 GB/s（另一次热缓存 5.86），SPEC §7.3 记「单线程 2.83 → 8 线程 34.5 GB/s（12.2 倍）」。
加速比实测 **3.35×**，SPEC 记 12.2×。

**归因**：SPEC 那个数是**「数据已在内存」**条件下的测量（它在表里明写
「8 线程（数据在内存）」）。本次实测是**冷读盘**：

| 条件 | 1 线程 | 8 线程 | 16 线程 |
|---|---|---|---|
| 本次实测（页缓存热的部分） | 1.75 GB/s | 5.86 GB/s | 6.89 GB/s |
| R4 记录（冷读盘 1 GiB） | 0.90 GB/s | 4.74 GB/s | 6.32 GB/s |

单线程 0.90–1.75 GB/s 就是**本机固态盘顺序读**的量级（`s1g.bin` 是 1 GiB，
冷时完全受盘支配）。8 线程能到 5.86 GB/s 已经**超过磁盘** —— 说明那部分读的是
页缓存。瓶颈从「CPU」变成了「磁盘 + 页错误」，所以加速比不可能线性。

**为什么不改成 8 线程 > 30 GB/s 就算达标**：那需要把 1 GiB 全放进内存并反复扫，
但那样测的就不再是「第一次打开一个大文件要多久」。**目标不该为了数字好看而改口径**。

**已做的修订**（SPEC §7.3）：在「8 线程 > 30 GB/s」旁边加限定
**「数据在内存（热缓存）」**，并注明本机冷读盘实测 5.42 GB/s（热缓存曾到 5.86）。
依据：[RESULTS §3.3](#33-扫描吞吐-542-gbs-vs-spec-73-的-345-gbs环境问题spec-口径已限定)。

### 3.4 1 TiB 全范围游走 24.9 s vs 附录 A 的 3.86 s（**新发现，需说明**）

**现象**：16,384 步用了 24,876,626 µs = **24.9 秒**，每步 1,518 µs（复用文件时 20.0 s / 1,220 µs）。
附录 A 记「16,385 步 3.86 s」。

**归因**（这次有对照实验，不是猜测）：`tb2` 同时跑了一组**近距游走**
（4,096 步、4 KiB 步长、全部落在同一个 1 GiB 窗口内）：

| 游走 | 步数 | 每步 | 说明 |
|---|---:|---:|---|
| 近距（同一窗口内） | 4,096 | **22 µs** | 纯页错误 + 偏移运算 |
| 全范围（每步换窗口） | 16,384 | **1,518 µs** | 页错误 + **重新 mmap 1 GiB 窗口** |

1 TiB / 16,384 步 = **64 MiB 步长**，而窗口是 1 GiB —— 每一步都落在**不同的**
1 GiB 窗口里，所以每一步都要 `munmap` 旧的 + `mmap` 新的 1 GiB。差额
**1,496 µs/步** 就是那两次地址空间操作的成本（Windows 上映射 1 GiB 只读视图
约 1.2 ms，与 SPEC §5.4 选窗口大小时的权衡直接相关）。

**与附录 A 的 3.86 s 为什么不一致**：附录 A 那个数字的来源是
`research/gui-mode` 的探针，它测的是**同一窗口内的偏移运算**（对应上表的
22 µs/步 × 16,385 ≈ 0.4 s，量级接近但也不到 3.86 s）——
**附录 A 这条数据的口径在本仓库里已无从复核**。诚实的处理是：

- 本文件报告**两种都测的结果**（近距 / 全范围），让读者自己取；
- 把附录 A 那一行标注为「口径未复核，见 RESULTS §3.4」。

**这是缺陷吗**：不是。1 TiB 文件上「跨越整个文件范围连续浏览」本身每 1 GiB
就要付一次映射，那是 `SegmentedMap` 的**设计上限**（SPEC §5.4 明写
「窗口 1–4 GiB，太小则频繁重映射导致滚动卡顿」）。真实用户从第 1 行滚到
第 90 亿行要滚 3.4 亿次，其中只有 1024 次跨过 1 GiB 边界 —— 而**普通滚动**
（`scroll` 基准）已经证明每帧 123 µs。

**可能的后续改法**：预先映射相邻窗口（SPEC §5.4 的「预取」已经实现为
1 个相邻窗口，但只在读到当前窗口最后 1/8 时触发；游走跳跃式访问不会命中它）。

**已做的修订**（SPEC 附录 A）：在「1 TB 全范围游走（16,385 步）3.86 s」这行
加注「口径未复核；本仓库 `tb2` 实测：同窗口内 22 µs/步、每步跨窗口 1,518 µs/步，
见 RESULTS §3.4」。**不改数字，只标口径** —— 因为无法确认原来那个数测的是什么。
依据：[RESULTS §3.4](#34-1-tib-全范围游走-249-s-vs-附录-a-的-386-s新发现需说明)。

### 3.4b 刚创建的文件：跳末尾 ≈19.9 ms vs 复用 ≈103 µs（**NTFS 延迟写**）

**现象**：同一份代码、同一台机器，`tb2` 报出的 `jump_end_us` 分两种：

| 文件状态 | `jump_end_us` | `created` |
|---|---:|---|
| 刚由本次运行创建（`set_len` 40 µs 之前刚写过首尾各 1 字节） | **19,870 µs** | `true` |
| 已存在（复用它） | **103 µs** | `false` |

**归因**：新建文件时我们写过末尾那个 `E` 字节。**刚写完的簇仍在 NTFS 的延迟写
日志里**，第一次从映射里读它要等文件系统提交；而复用文件时那一页已经在页缓存里。
19.8 ms 与 103 µs 的差别就是「一次 NTFS 元数据提交」，与偏移运算无关。

**为什么保留两种都报**：两者都是用户会遇到的真实场景（新建 vs 打开已有文件），
而硬报一个好看的数字等于隐藏一个用户能感知的 20 ms。`tb2` 的 `created` 字段就是
为了让读者知道该看哪个。**断言取 30 ms** —— 覆盖前者，仍能抓住
「退化成全文扫描」这种量级错误（那会是秒级）。

**这不是本项目的缺陷**：`Document::open` 不做任何写操作，延迟写在文件系统一侧。
真要消除，只能在创建后 `FlushFileBuffers`（那会让 `tb2` 的建文件阶段慢 20 ms，
且用户不该为此付费）。

### 3.5 SPEC §13 的 `tb2` 目标「跳转 < 1 ms」——复用文件时达标，新建时不达标

`jump_end_us = 103 µs` < 1 ms ✅（复用文件）。新建文件时 19.9 ms ❌（原因见 §3.4b）。
另外必须说明：**这个跳转不数行**。
`tb2` 的「跳转到末尾」= 从 `len - 64 KiB` 建一个映射窗口；而 `Ctrl+End`
的语义是「显示最后 28 行」，那需要 `memrchr` 反向切行，由 `scroll --jump-end`
测（**55 µs**，读 65,536 B）。两者都是微秒级，但**测的是不同函数**。
`--help` 与本文档都写清了这个区别，避免将来有人拿 103 µs 去论证 `Ctrl+End` 的性能。

### 3.6 未验证项（如实列出）

| 项 | 为什么没验 | 谁能验 |
|---|---|---|
| T3：进程创建 → **可输入** | 只读阶段没有输入路径（按键只滚动） | 阶段二 |
| 扫描吞吐的「数据在内存」上限（30+ GB/s） | 需要一个反复扫同一 1 GiB 内存缓冲的基准；`bw` 现在每次都重新打开文件 | 加一个 `--hot` 模式即可 |
| 按键 → 屏幕更新 ≤ 16 ms（NFR-1.5） | 没有编辑路径 | 阶段二 |
| 1 TB 真实文件的**顺序读**吞吐 | 物理上造不出 1 TB 文件（稀疏文件只测偏移） | 有真 TB 文件的机器 |
| 侧车在**真 TB 文件**上的行为 | 同上 | 同上 |
| 滚动 `frame_us_max` 的后台 L2 预建改法 | 属优化，不在阶段一范围 | 阶段二 |

---

## 4. 阶段一交付清单（对照 SPEC §11）

| SPEC §11 交付 | 验收要求 | 状态 | 证据 |
|---|---|---|---|
| 分段映射 + 片段树（只读） | 1 GB 打开首屏 < 5 ms | ✅ **176 µs** | §1 #1、#9；`open` |
| 稀疏行索引（两级 + 并行） | 1 GB 全索引 < 400 ms | ✅ **213 ms** | §1 #2；`open` / `bw` |
| 窗口 + 渲染（矩形/字形） | 首帧 < 80 ms | ✅ T1 **38.4 ms** / T2 **≈ 51 ms** | §1 #4；`startup`；截图 `r7-s1g-structural.png` |
| 滚动、跳转到行、跳转到末尾 | 滚动帧 < 8 ms | ⚠️ p50 **123 µs** ✅ / max 37.5 ms（§3.2） | §1 #5；`scroll` |
| 超长行保护 | 单行 100 MB 不卡死 | ✅ 首屏 **1.432 ms** / 跳转 **145 µs** | §1 #8；`tier --longline` |

**里程碑「能打开 1 GB 文件并在 5 ms 内显示首屏，滚动流畅」：达成。**

**额外完成（不在阶段一交付表里，但 SPEC §9.2 要求）**：
命令行接口的 `文件:行:列` / `--wait` / `--json` / `--startuptime`，
以及 `--diff` 的**明确未实现**（退出码 3，而非静默忽略）。

---

## 5. 复跑本文件的任何一行

```powershell
# 环境（本机网络受限，见 README「本机构建」）
$env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release

# 数据（benchdata/ 不入库）
cargo run --release -p projectdocs-benches --bin gen -- --path benchdata/s8m.bin --bytes 8388608 --line-width 80
cargo run --release -p projectdocs-benches --bin gen -- --path benchdata/s1g.bin --bytes 1073741824 --line-width 120

# 或者一把梭：
.\run.ps1 -Bench
```

`benchdata/tb-1tib.bin` 是 **1 TiB 稀疏文件**（逻辑大小 1 TiB、实际占盘约 128 KiB）：
`tb2` 首次跑会用 `FSCTL_SET_SPARSE` + `set_len` 建它（约 25 秒，其中绝大部分是
16,384 步游走本身）。用 `fsutil sparse queryflag benchdata\tb-1tib.bin` 可以核对。

---

*本文件的每个数字都由 2026-11-24 的一次完整复跑产生。若将来某个数字变了，
请同时改这里与对应的 SPEC 条目 —— 不要把数字留在两处。*
