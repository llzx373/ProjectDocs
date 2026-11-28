# 保存路径能用上"现代文件系统"吗？—— NTFS / ReFS 特性实测与取舍

**日期**：2026-11-28
**问题原文**：考虑一下现代文件系统比方 NTFS 有没有更好的特性支持当前软件的编辑保存，比方
`FSCTL_INSERT_FILE_REGION` 等特性。

> **实施状态（2026-11-28，同一天落地）**：§5 的 #1（`NO_BUFFERING` 写侧）、#2（`TailInPlace`
> 档 + 重做日志）、#3（备份流式写）已实现，实测 **1 GiB 末尾追加 1 字节：1.15 s → 2.6 ms**、
> **全量重写端到端：1.63 s → 1.15 s**；#5（硬链接备份）与 #6 明确不做。
> **一处与本文的偏差**：纯截断（文档变短）**没有**接进 `TailInPlace` —— 缩长度要
> `SetEndOfFile`，而被本进程映射着的文件会拒绝它（实测 `ERROR_USER_MAPPED_FILE`，
> os error **1224**），要接它得先做 UI 线程与保存线程之间的"交出映射"握手。
> 证据与后续见 §4.3。落地清单见 §9。

**一句话回答**：**那个特性在 Windows 的公开 API 里不存在**（最新 SDK 全树无此宏、协议文档无此 op），
NTFS 上唯一能"作弊"的块克隆**也没实现**（实测错误码 1）。但这次实测顺手证明了另一件事：
**真正卡住长度变化的不是文件系统，是"只有等长/全量两档"这个分类** —— 1 GiB 里 99.99% 的
字节和被保存的文件一模一样，而它们在两种情况下都不必重写。

| 想法 | 存在吗 | 实测（本机 F:，NTFS，NVMe） | 对本项目的结论 |
|---|---|---|---|
| `FSCTL_INSERT_FILE_REGION` / `DELETE_FILE_REGION` | ❌ **不存在**（SDK 全树无此宏，MS-FSCC 无此 op） | 无从测 | 不设计、不预留 |
| 块克隆 `FSCTL_DUPLICATE_EXTENTS_TO_FILE` | ⚠️ ReFS/Dev Drive 有，**NTFS 没有** | 卷标志 `BLOCK_REFCOUNTING=False`；ioctl 返回 **1**（`ERROR_INVALID_FUNCTION`），目标长度仍是 0 | NTFS 上放弃 |
| 稀疏 + `FSCTL_SET_ZERO_DATA` | ✅ 有 | 稀疏文件清零释放块；非稀疏不释放。**"只写尾部到空文件"从 0.440 s → 0.002 s** | 只当护栏（见 §3.2 的 VDL 陷阱） |
| `FILE_FLAG_NO_BUFFERING` 写 | ✅ 有 | 1 GiB 顺序写：**1.224 s → 0.679 s**（5 轮 A/B 中位），且抖动从 1.16–1.91 收到 0.66–0.71 | ✅ **建议做**（§3.3） |
| 原位尾部平移（`SetEndOfFile` + 反向拷贝） | ✅ 纯 Win32，无新 API | 尾 1 MiB **7 ms**／尾 512 MiB 540 ms | ⚠️ 不原子，见 §3.4 |
| 硬链接当 O(1) 快照 | ✅ 有 | 256 MiB 建链 **3.6 ms**；`ReplaceFileW` 之后旧内容仍完好（哈希不变） | ⚠️ 只能同卷，见 §3.5 |
| ADS 存 `.pdlines` 侧车 | ✅ 有 | `ReplaceFileW` 之后**新文件自己的** `:pdlines` 存活 | ❌ 不建议（§3.6） |
| `TxF` / `SetFileValidData` / `FSCTL_FILE_LEVEL_TRIM` / `FileRenameInfoEx` | ✅ 有 | 没测（不值得测） | ❌ 逐条理由见 §3.7 |
| **按编辑形状分档**（不是文件系统特性） | — | 1 GiB 追加 1 字节 **0.0007 s**、截断 **0.0007 s** | ✅ **最该做**（§4） |

> 所有数字都能用 `research/ntfs-save-probe.ps1` 复跑（§6）；口径与机器见文末。

---

## 0. 先把"现在贵在哪"摆出来

`crates/core/src/save.rs` 今天是两档（第三档只是跨卷兜底）：

| 档 | 判据 | 1 GiB 文档实测 |
|---|---|---|
| `InPlace` | `doc_len == file_len` 且每个 `Original` 片段的平移量为 0 | 改 1 字节 = 写 1 字节，**0.002 s**（干净页缓存） |
| `Rewrite` | 其它一切（**长度一变就落到这里**） | `target/release/save.exe --only insert`：**p50 1,632,251 µs**、max 1,819,009 µs、`bytes_written` 1,073,741,825、`chunks_written` 257、峰值额外内存 4,208,963 B |

也就是说：**在 1 GiB 文件末尾多敲一个字，要付一次 1.6 秒的全量重写**。这就是本节要回答的
"能不能借文件系统省掉它"。

同机同卷、同形状的原生对照（缓冲读 1 GiB → 4 MiB 块写 1 GiB → `FlushFileBuffers`）：

```
(a)  缓冲写 + 落盘                     1.076 s   （另一轮 1.159–1.910 s，中位 1.224 s）
(a2) 缓冲读 + NO_BUFFERING 写 + 落盘    0.656 s   （另一轮 0.657–0.708 s，中位 0.679 s）
```

两份数字差 ~0.5 s，那部分是应用自己的数据通路（片表遍历 → 页缓存 → 用户缓冲的第二次拷贝 +
每 4 MiB 一次进度回调），不是文件系统的账。

**口径注记（踩过的一个坑）**：`save.exe --only equal` 报 **p50 233,399 µs**，但同一台机器上
"1 字节原位写 + 落盘"在**干净页缓存**下只要 **0.002 s**。原因实测是这样：

```
干净文件 FlushFileBuffers               17.4 ms
刚复制完的 1 GiB 文件 FlushFileBuffers   475.6 ms   ← 基准的准备步骤自己留下的脏页
同一文件再 flush 一次                    0.1 ms
```

`FlushFileBuffers` 刷的是**整个文件的脏页**。基准为了不毁 `benchdata/` 先把文件复制一份，
那 1 GiB 脏页就记在了保存头上。凡是要给"原位档"计时，都得先把准备步骤的脏页刷掉，
否则量的是别人的 Writeback。

---

## 1. `FSCTL_INSERT_FILE_REGION`：不存在，别再找了

网上（2026 年的一批中文"技术文章"）确实有"Windows 10 1903 / Server 2022 起提供
`FSCTL_INSERT_FILE_REGION`，NTFS 与 ReFS 都支持"的说法。**本机核实结果：查不到任何一手证据。**

三条互相独立的否证：

1. **Windows 11 SDK 10.0.26100 的 `Include` 全树 grep `FSCTL_(INSERT|DELETE)_FILE_REGION`
   → 零命中。** 该头文件里名字带 `FILE_REGION` 的只有 `FSCTL_QUERY_FILE_REGIONS`（161 号，
   `FILE_ANY_ACCESS`，只读），以及它的输入/输出结构 `FILE_REGION_INPUT` / `FILE_REGION_OUTPUT` /
   `FILE_REGION_INFO`。没有插入、没有删除、没有任何"移动字节"的 op。
2. **协议文档也没有**：[MS-FSCC 2.3.55](https://learn.microsoft.com/openspecs/windows_protocols/ms-fscc/4630b33f-a955-4ce0-91b6-fd4ba4aac1ce)
   只有 `FSCTL_QUERY_FILE_REGIONS` 的请求/响应格式（`DesiredUsage` 查的是"哪段是有效数据"）。
   MS-FSA 里有的是 [`FSCTL_DUPLICATE_EXTENTS_TO_FILE`](https://learn.microsoft.com/openspecs/windows_protocols/ms-fsa/4623bf0a-ab5f-4ab6-9c03-b8372c7aa06b)（克隆），不是插入。
3. **`windows` crate 也没有**（同理：它由 SDK 元数据生成）。项目里要写这一条，得自己编一个
   `CTL_CODE` —— 那是拿未定义 opcode 去撞驱动的私有实现，不是"用文件系统特性"。

**顺便说清楚"用户为什么会有这个印象"**：这个需求在 Linux 上是真的存在的 ——
`fallocate(FALLOC_FL_INSERT_RANGE)` / `COLLAPSE_RANGE`（[LKML 2014 年的原补丁](https://lkml.org/lkml/2014/3/31/289)，
ext4 / XFS 支持）。但**它也不解决问题**：在提出它的那封邮件里就写着
"offset and len should be block size aligned"（[v2](https://lkml.org/lkml/2014/5/8/154)）。
一次按键是 **1 字节**，不是 4096 字节；块对齐的插入只能帮你把"插入点之后的内容"整块挪走，
挪完还得在块内做一次 memmove。**这说明"按字节插入"这类 API 在任何文件系统上都不会有**，
不是 Windows 少写了一个 FSCTL。

---

## 2. 块克隆：NTFS 上真的没有（这次有两条独立证据）

块克隆（reflink）是"原子保存"唯一能受益的机制：把没变的区间从原文件"克隆"进临时文件，
只写改动的那几百字节，然后 `ReplaceFileW`。1 GiB 的保存会变成毫秒级。实测：

```
GetVolumeInformationW(F:\)  flags = 0x03E72EFF
  FILE_SUPPORTS_BLOCK_REFCOUNTING      False      ← 关键位 0x08000000 没置
  FILE_SUPPORTS_INTEGRITY_STREAMS      False      （ReFS 专属）
  FILE_SUPPORTS_SPARSE_FILES           True
  FILE_SUPPORTS_HARD_LINKS             True
  FILE_SUPPORTS_USN_JOURNAL            True

FSCTL_DUPLICATE_EXTENTS_TO_FILE(src, dst, 0, 0, 64 MiB)  → 错误码 1 = ERROR_INVALID_FUNCTION
                                                             目标文件长度仍然是 0
FSCTL_DUPLICATE_EXTENTS_TO_FILE(...) 整份 1 GiB          → 错误码 1，2.1 ms
```

（第一次探测时我把 `FILE_SUPPORTS_BLOCK_REFCOUNTING` 写成了 `0x00800000`（那是
`FILE_SUPPORTS_EXTENDED_ATTRIBUTES`），于是误报了一次 `True`；第二轮用正确的位复测才定案。
**卷标志与实际行为两条证据一致**，这才叫"确认"。）

结论：**这条路上 NTFS 没有牌**。ReFS / 开发驱动器（Dev Drive）才有，而本机 5 个卷全是 NTFS，
发行版没有理由改这个前提。若将来真要在 ReFS 上支持，注意一个别人不常讲的限制：
**克隆保留字节偏移**，目标偏移必须同样按簇对齐 —— 一次 1 字节的删除会把整个尾巴的落点
打歪 1 字节，那段就**克隆不了**了，只能"克隆前缀 + 逐字节写尾巴"。也就是说块克隆能救的
是"等长或簇对齐长度的改动"，救不了"敲一个字"。

---

## 3. NTFS 上确实存在、与保存有关的机制（逐条实测）

### 3.1 `FSCTL_QUERY_FILE_REGIONS`（161）：能读，帮不上保存

返回某段区间"是不是有效数据（VDL）"。实测 16 MiB 文件、`DesiredUsage =
FILE_REGION_USAGE_VALID_CACHED_DATA`：

```
total=1 count=1 [0+16777216 usage=0x1]
```

对保存路径没有决策价值（我们不写稀疏尾部）。唯一低成本用处：保存后断言
"VDL == EOF"，即"没有留下有效性空洞" —— 是个便宜的自检，不是功能。

### 3.2 稀疏 + `FSCTL_SET_ZERO_DATA`：只在一个地方有用，但那是个大坑

```
16 MiB 普通文件  已分配区间 [0+16 MiB]
FSCTL_SET_SPARSE → 0 ；FSCTL_SET_ZERO_DATA [4 MiB, 8 MiB) → 0
                 已分配区间 [0+4 MiB] [8 MiB+8 MiB]      ← 块真的释放了
同一操作在非稀疏文件上：错误码 0，但已分配区间仍然 [0+16 MiB]（只是把字节清零）
```

**VDL 空洞陷阱（这一条比稀疏本身重要）**：往一个**新建的空文件**的高位直接写尾部：

```
写最后 1 MiB（新文件，普通）  0.440 s   已分配 [0 + 1 GiB]   ← NTFS 把前 1023 MiB 全归零了
写最后 1 MiB（新文件，先 SET_SPARSE）0.002 s  已分配 [1072693248 + 1048576]  ← 只分配 1 MiB
```

差 **220×**。所以：**任何"只写尾部"的方案，都必须先 `FSCTL_SET_SPARSE`**，否则 NTFS 会按
"有效数据长度"语义把你没写的部分老老实实归零 —— 等于全量写，还多花了分配元数据的时间。
（这也是 §4 那个"尾部原位"档为什么不去新建临时文件的原因。）

### 3.3 `FILE_FLAG_NO_BUFFERING`：**建议做，唯一的"纯文件系统"收益**

5 轮交替 A/B，同一份 1 GiB 冷/热混合文件、4 MiB 块、都含 `FlushFileBuffers`：

| 写侧 | 各轮 | min | 中位 | max |
|---|---|---|---|---|
| 缓冲 | 1.910 / 1.247 / 1.159 / 1.214 / 1.224 | 1.159 | **1.224** | 1.910 |
| `NO_BUFFERING` | 0.657 / 0.665 / 0.679 / 0.693 / 0.708 | 0.657 | **0.679** | 0.708 |

**快 1.8×，而且抖动小得多**（缓冲写的最差一轮是 1.91 s，接近最好一轮的 1.65 倍）。
原因不难理解：缓冲写要把 1 GiB 拷进页缓存、再由惰性写线程搬到盘上、最后 `FlushFileBuffers`
等它排空；`NO_BUFFERING` 直接从我们的 4 MiB 缓冲 DMA 到盘，页缓存这一趟省掉了。

约束（都实测过，不是抄文档）：

- **偏移与长度必须 4 KiB 对齐**：`write(4 MiB)` 之后再写 100 字节 → 错误码 **87**
  （`ERROR_INVALID_PARAMETER`）。所以**最后一段 `doc_len % WRITE_CHUNK` 之后剩下的零头
  必须走缓冲写**（或者补齐到 4 KiB 再 `SetEndOfFile` 回真实长度）。
- **块大小别再往上调**：1 / 4 / 8 / 16 / 32 / 64 MiB 各扫两轮，4 MiB 已经在平台上
  （0.42–0.48 s）。**这一句只敢引用交替 A/B 的数**：那轮"扫一遍"里 8 / 16 / 32 MiB 出过
  1.29–4.16 s 的离群值（连续建删 1 GiB 文件、上一轮的 writeback 还没排空），而同配置在
  交替 A/B 里的最大值是 0.708 s。`WRITE_CHUNK = 4 MiB` 的另外两个理由（内存、取消延迟）
  不受影响，**不用改**。
- Rust 侧不需要新的 `unsafe`：`std::os::windows::fs::OpenOptionsExt::custom_flags(0x2000_0000)`。
  建议**开一次探测 + 失败回退**（`NO_BUFFERING` 在少数重定向器/文件系统过滤器上会以 `ERROR_INVALID_PARAMETER` 被拒），
  回退路径就是今天的代码。
- 语义副作用：写完的文件不在页缓存里，紧接着的"重新映射读一遍"会走盘（我们今天保存后确实
  会重新 `adopt_saved_file`）。若要避免，可在替换后对前 128 KiB 做一次预热读 —— 但那是
  另一件事，别混进这一批。

**预计端到端**：1.632 s − (1.224 − 0.679) ≈ **1.1 s**（−33%）。这个数是推的，接入后必须
用 `save.exe --only insert` 复跑确认，不许直接写进 README。

### 3.4 原位尾部平移（`SetEndOfFile` + 反向逐块拷贝）：能用，但不该做默认档

"在文件中间插 1 字节"在纯 Win32 下可以这样模拟：`SetEndOfFile(len+1)`，再从后往前把
`[P, EOF)` 的块搬到 `+1` 处（memmove 方向），最后写那 1 字节。实测（1 GiB 文件，脏页先刷）：

```
尾 1 MiB   → 0.007 s
尾 512 MiB → 0.540 s
```

看起来很美（0.007 s vs 1.632 s），但它有两个必要条件，本项目都过不去：

1. **它不原子**。目标文件在搬的过程中就是坏的（前 P 字节对、后面对不上），掉电留半成品 ——
   正撞 NFR-2.2「保存原子性：临时文件 + 原子替换，断电不留半成品」。用写前日志补救？日志要把整个尾巴存一遍，
   **成本等于平移本身**，白干。
2. 它只在"改动靠近文件尾部"时赚钱，改动靠近头部时比全量重写更贵（读+写 2×尾巴）。

所以：**不作为默认档**。它唯一合理的形态是 §4 里那个"尾部原位"档的退化情形（P 在尾部，
尾巴只有几 KiB，压根不用搬），而那个档根本不需要搬字节。

### 3.5 硬链接 = O(1) 快照：对崩溃备份有意义，但只能同卷

```
CreateHardLinkW(256 MiB 文件 → 快照名)   3.60 ms       （复制要 ~0.2–1.2 s）
ReplaceFileW 覆盖原文件（err 0）之后：
  快照长度仍是 256 MiB，SHA256 与原件一致        ← 旧内容靠第二条链活着
```

`ReplaceFileW` 只换目录项，所以"硬链接 + 原子替换"天然是一对：**保存一次 = 免费留一份旧版本**。
但它有两个硬限制：

1. **必须同卷**。崩溃备份目录是 `%LOCALAPPDATA%\ProjectDocs\backup\`（C:），而用户文件常
   在 D:/E:/F: —— 跨卷建不了硬链接。要用它，备份目录就得改成"跟着文件走"
   （同目录隐藏子目录或卷根下 `.pdcbackup\`），这会把 `recovery` 里那套"为什么不用同目录"
   的论证（只读文件、只读目录、卷满恰恰是"未保存"的常见原因）重新翻开一遍。
2. **原位写会穿透**：两条链共用一个 inode，`InPlace` 档写目标文件 = 把快照也改了。
   换句话说，"硬链接快照"只对 `Rewrite`（走 `ReplaceFileW`）安全 —— 而 `Rewrite` 恰好是
   我们想消灭的那一档。

**结论**：先记下来，别做。它救的是"备份 1 GiB 要 1.2 s"，而我们真正该改的是备份在全量
写盘时**把整个文档读进内存**（`app.rs::write_exit_backup_at` 里 `doc.read_range(0, len)`，
1 GiB 文档 = 1 GiB 分配）—— 那件事不需要文件系统帮忙，`save.rs` 里现成的
`ByteSource` 流式写就能复用。

### 3.6 ADS 当侧车：技术上可行，但不该做

实测（这是我最想验证的一条，因为"把 `.pdlines` 塞进 ADS 就再也不会有孤儿侧车文件"听上去很美）：

```
目标文件 :pdlines = 'OLD-INDEX'；替换文件 :pdlines = 'NEW-INDEX'
ReplaceFileW → 0
结果：目标文件的 :pdlines = 'NEW-INDEX'          ← 新索引活着，没被旧流覆盖
```

也就是说 ADS 方案**在这台机器上是走得通的**（`ReplaceFileW` 保留的是替换者的流）。但仍然不建议：

- Git、`zip`、`robocopy`（不带 `/COPYALL`）、大多数网络盘、FAT/exFAT 拷贝**都看不见 ADS** ——
  索引会静默消失，而"静默消失"正是本项目最忌讳的失败形态；
- `.gitignore` 管不了 ADS，用户也无法"手动删掉那个侧车"；
- 侧车之所以是**可见的独立文件**，本来就是为了"信任条件不满足时能一眼看出要重建"。

一句话：ADS 能省一次目录污染，换来一个不可见的失效面。**不做。**

### 3.7 逐条否掉（附理由，供下次别再讨论）

| 机制 | 否掉的理由 |
|---|---|
| `TxF`（事务化 NTFS） | Microsoft 已明确不建议使用；且它是"文件级事务"，不是"区间级" |
| `SetFileValidData` | 需要 `SeManageVolumePrivilege`（管理员）；我们不做"跳过归零"的写 |
| `FSCTL_FILE_LEVEL_TRIM` | 用于把已释放区间通知给存储栈（SSD TRIM），与保存耗时无关 |
| `FSCTL_MARK_HANDLE` / `PROTECT_CLUSTERS` | 为 VSS 快照服务：保护簇上的写会被重定向。我们没有 VSS，用了只会更慢 |
| `FileRenameInfoEx`（`SetFileInformationByHandle`） | 单调用、POSIX 语义（能在目标被打开时改名）；但它**不保留**目标文件的 ACL/ADS/创建时间，而 `ReplaceFileW` 保留 —— 换过去是倒退。只在"目标被别人打开、`ReplaceFileW` 失败"时值得当第三条兜底 |
| USN 日志 | 读卷句柄要管理员；实时重载当前用"长度 + mtime 指纹 + 节流轮询"，事件驱动的正解是 `ReadDirectoryChangesW`，不是 USN |
| `CopyFile2` | 无块克隆时它就是"带进度/取消的复制"；只对备份路径有意义，且解决不了 §3.5 的内存问题 |

---

## 4. 真正的杠杆：按**编辑形状**分档（这一节不需要任何新 API）

观察一句话：**全量重写时，1 GiB 里有 99.99% 的字节和被保存的文件逐字节相同** ——
不管文件系统支不支持克隆，这些字节在"等长档"里本来就不用写。它们落到 `Rewrite` 里，
唯一原因是**判据只有两档**：

```rust
let mut in_place_ok = doc_len == file_len;      // ← 长度一变，整份重写
```

而"长度变了"这件事，大多数时候发生在**文件尾部**：

| 编辑形状 | 今天的档 | 需要写的字节 | 1 GiB 实测 |
|---|---|---|---|
| 在末尾追加 1 字节 | `Rewrite` | 1,073,741,825 | 1.632 s |
| 在末尾追加 1 MiB | `Rewrite` | 1,074,790,400 | ≈1.6 s |
| 删掉最后 1 KiB | `Rewrite` | 1,073,740,800 | ≈1.6 s |
| **同上，原位做** | — | **1 / 1,048,576 / 0** | **0.0007 / 0.0020 / 0.0007 s** |

**新增第四档 `TailInPlace`（尾部原位）**：

> 判据：设 `P` = 文档与文件**第一个**不再逐字节对应的偏移（一趟遍历片段就能得到：遇到
> 第一个 `Add`，或第一个文件偏移 ≠ 文档偏移的 `Original`）。若 **`[P, doc_len)` 里的片段
> 全是 `Add`**（即文档尾部没有引用任何原文），则：把 `[P, doc_len)` 写进原文件的同一偏移
> → `SetEndOfFile(doc_len)` → 落盘。

- 成本 **O(doc_len − P)**，与文件大小无关；`P == file_len` 时就是"纯追加"，
  `doc_len < file_len` 时就是"截断/尾部替换"。
- 覆盖的日常操作（按文件大小无关的方式计价）：在 1 GiB 文件末尾敲字、改最后几行、
  删掉尾部若干行、`--pipe-range`/`--replace` 落在末尾、AI 追加一段。
- 判据复用现在 `plan()` 里的游标逻辑，**不读字节**，仍然 O(片段数)。
- 现有三档的判据顺序不动：`InPlace`（等长）→ `TailInPlace`（尾部）→ `Rewrite`（其余）。
  中间插入（改动两侧都有未变的原文）**仍然只能全量重写** —— 这就是 §2 说"文件系统帮不上"
  的那个格子，别指望有更好的答案。

### 4.1 唯一的代价：它不原子，必须拍板

`Rewrite` 的原子性来自"只动临时文件 + `ReplaceFileW`"。`TailInPlace` 直接改目标文件，
掉电时文件 = 原前缀 + 可能半截的尾巴，**这是真的半成品**。三个选项（都需要在文档里说清楚）：

| 选项 | 做法 | 掉电语义 | 成本 |
|---|---|---|---|
| **A. 默认关** | `--tail-in-place` / 设置项 | 守住 NFR-2.2 原文，但用户得先知道有这个开关，收益基本拿不到 | 0 |
| **B. WAL 加"原长度"** | 写日志 = `(原文件长度, [P, doc_len) 的新字节)` → 落盘 → 再改目标 | 恢复时按日志截回长度并重写尾部，**不留不可恢复的半成品** | 日志体量 = delta（追加 1 字节就是 9 字节） |
| **C. 窄口径默认开** | 只在"纯追加且 delta ≤ 64 KiB"时自动用 | 窗口 = 几十微秒的写 + 一次 flush；但严格说仍改了 NFR-2.2 的措辞 | 0 |

**建议 B**（现有 `write_wal` 已经有 header + 段表，加一个"原长度"字段、把"原字节"语义换成
"新字节"即可；恢复方向相反这件事要写进注释），并把 NFR-2.2 改写成
「断电不留**不可恢复**的半成品：临时文件 + 原子替换，或**写前日志 + 原位**」。
不建议 C：靠阈值猜"什么时候可以破坏原子性"，是把一条硬约束变成软约束，日后没人说得清。
方案 B 的好处是**不需要再定任何阈值**：它的 I/O 是 2×delta（日志 + 原位写），而全量重写是
2×n（读 + 写），delta < n 时它就比今天便宜，delta 再大也不会更贵。

### 4.2 对偶情形（改在头部、后缀没变）不值得做

它需要 §3.4 的平移（2× 尾巴的 I/O、同样不原子），而收益只有 2× 里的一半 —— 与 B 的
1000× 不在一个量级。**明确不做**。

### 4.3 落地时被现实改掉的一条：纯截断不进这个档（`ERROR_USER_MAPPED_FILE`）

计划里"删掉尾部 1 KiB 只要 0.0007 s"这一条**没有落地**，原因是实测撞出来的：

```
tail 档写完内容后 set_len(doc_len) →
  Io { step: "设置文件长度（SetEndOfFile）", source: "...（请求的操作无法在使用用户映射区域打开的文件上执行。 (os error 1224)）" }
```

`ERROR_USER_MAPPED_FILE`。而编辑器的**整个读路径**都建立在 `SegmentedMap` 之上（打开、
滚动、索引、搜索全走它），保存期间那张映射还在 —— NTFS 拒绝在文件有用户映射时缩长度，
这与"是不是我们自己的句柄"无关。

三条出路，逐条否掉两条：

| 出路 | 为什么不行 |
|---|---|
| 保存前把本进程的映射放掉（`active = None`） | 前台路径可行；后台保存线程**放不掉 UI 线程的映射**（那是 `&mut Document` 才有的能力），而用户只要在保存期间滚动一下就会重新映射 |
| 失败后降级成全量档 | 后台保存线程手里没有"全量档的段"（`save_snapshot` 只收到判档时算好的那些段），重建计划需要 `&Document` |
| **判据里排除掉它**（`doc_len >= file_len`） | ✅ 采用：尾部档只做"只增不减"的尾部改写，纯截断留在全量档 |

代价是"删掉尾部若干行"仍是 O(n)。要接回来，需要一次 **UI 线程 → 保存线程的"交出映射"
握手**（UI 线程在 spawn 保存任务前放掉窗口、保存期间不重新映射，失败则整体退回全量档）。
那是一次独立的、有并发语义的改动，不该塞进这一批。

**实现侧的附带好处**：既然不缩长度，尾部档连 `SetEndOfFile` 都不需要 —— 把
`[P, doc_len)` 连续写下去本身就把长度顶到了 `doc_len`。判据里多出来的那条
`doc_len >= file_len` 也顺带把"整份文档都是新打出来的空文件"这类情形挡在档外。

---

## 5. 落地顺序（按 收益 ÷ 风险）

**状态**：#1 #2 #3 已做（实测数字见 §9）；#4 只留了护栏（`write_segments_rewrite` 里
"写不进去就从 0 退回缓冲"那条）；#5 #6 不做。

| # | 做什么 | 收益 | 风险 | 工作量 | 状态 |
|---|---|---|---|---|---|
| 1 | `Rewrite` 的写侧改 `NO_BUFFERING`（尾部零头补零后截掉） | 端到端 1.63 s → **1.15 s**（写侧 1.22 → 0.68 s） | 低：对齐被拒自动退回缓冲 | `save.rs` + `sys.rs` + 2 条测试 | ✅ 已做 |
| 2 | 新增 `TailInPlace` 档 + 重做日志 | 1 GiB 末尾追加 1 字节 **1.15 s → 2.6 ms** | 中：动 `plan()` 判据、动 `SaveStrategy` 枚举、改 NFR-2.2 措辞 | 判据 + 计划 + 写路径 + 2 种日志 + 8 条测试 | ✅ 已做（纯截断除外，见 §4.3） |
| 3 | 退出备份改成流式写 | 1 GiB 文档退出时不再分配 1 GiB | 低 | `recovery` + `app.rs` 各一处 | ✅ 已做 |
| 4 | 稀疏护栏 | 防 220× 的坑 | — | 文档 + 回退路径 | ✅ 只留文档/回退 |
| 5 | 崩溃备份用硬链接 | 备份 1.2 s → 3.6 ms | 高：要改备份目录策略（跨卷），且只对 `Rewrite` 安全 | — | ❌ 不做 |
| 6 | ADS 侧车 / 块克隆 / `INSERT_FILE_REGION` / TxF | — | — | — | ❌ 不做（§1、§2、§3.6、§3.7） |

### 落地后的实际造红方式（沿用本项目"没有造红方式的断言不算断言"）

- **#1**：`rewrite_with_a_tail_that_is_not_a_multiple_of_4k_matches_the_reference`
  （4 MiB + 3 字节的文档：最后一段必须补零 → 写 → 截掉，`bytes_written` 仍是真实值）。
  造红方式 = 去掉补零那几行（写会以 `ERROR_INVALID_PARAMETER` 失败）或忘了 `set_len`
  （文件比参考模型长）。
  **墙钟数字不进断言**：基准只报 `save_us_p50`，不设门槛 —— 1 GiB 的量级在这台机器上
  一轮能差出 0.5 s（§3.3 的抖动），把墙钟写成断言就是给自己埋一个 flaky 测试。
- **#2**：`appending_at_eof_picks_the_tail_tier_and_writes_only_the_delta`（判据 + 三证据
  `plan_bytes`/`bytes_written`/`chunks_written` 都 == 1 + 日志清干净 + 再存一次退化成 0 字节）；
  `the_tail_tier_writes_a_redo_log_with_the_documented_layout`（日志布局，将来写恢复工具的人
  照着它读）；`a_middle_insert_still_falls_back_to_the_full_rewrite` 与
  `deleting_at_eof_stays_on_the_rewrite_tier`（两条反例：前者钉"尾部还引用原文"，
  后者钉"映射中的文件不认 `SetEndOfFile`"）。
  造红方式 = 把判据改回 `doc_len == file_len`（前三条红），或给尾部档加一句
  `set_len`（最后一条红）。

---

## 6. 复跑与机器

```powershell
pwsh -NoProfile -File research\ntfs-save-probe.ps1                 # 默认 1 GiB，全部小节
pwsh -NoProfile -File research\ntfs-save-probe.ps1 -MiB 256 -Rounds 3
```

| 项 | 值 |
|---|---|
| OS | Windows 11 专业版 **10.0.26300** |
| 卷 | `F:` NTFS，簇 **4096 B**，可用 ~150 GB；本机 5 个卷全是 NTFS（无 ReFS / Dev Drive） |
| 磁盘 | 磁盘 2 = ZHITAI PC005 Active 1TB（NVMe SSD） |
| 权限 | **非管理员**（所以 USN 日志、`SetFileValidData` 一类根本没测） |
| SDK | Windows 11 SDK 10.0.26100（`winioctl.h` 就是 §1 的第一条证据） |
| 应用侧数字 | `target/release/save.exe`（2026-11-28 07:58 构建）`--path benchdata\s1g.bin --only insert\|equal --runs 3` |
| 原生对照 | 同一份 1 GiB 文件、4 MiB 块、`FlushFileBuffers`；计时只覆盖"读 + 写 + 落盘"，不含准备步骤（其脏页先刷掉，见 §0 注记） |

**口径诚实性**：所有"更快"都是同一台机器、同一个卷、同一份数据上的 A/B 或交替多轮；
表格里的单次数字都注明了轮次，噪声大的地方（缓冲写的 1.16–1.91 s）给了区间而不是挑最好的一轮。

**复跑脚本自己踩的两个坑（都写进脚本注释了，免得下一个人重踩）**：

1. `FlushFileBuffers` 会把**整个文件**的脏页刷一遍 —— 准备步骤（复制 1 GiB）留下的脏页会被
   算到"保存"头上（实测差额 475 ms vs 0.1 ms）。脚本里所有"原位动作"在计时前都先 flush 一次。
2. **变量名不能和 `param()` 里的 `[switch]` 同名**：`$keep = ...` 实际是在给 `[switch]$Keep`
   赋值，报的错是"无法把 String 转成 SwitchParameter"，看上去像哈希 API 坏了 —— 我第一次
   排查时错怪了 `Get-FileHash`。同类坑：`$Dir` / `$MiB` / `$Rounds` 也都不能用。

---

## 7. 与四条铁律的对照

| 铁律 | 本文的建议怎么守 |
|---|---|
| 高亮是纯装饰 | 不涉及 |
| **打开只建结构，不读内容** | `TailInPlace` 的判据只看片段序列的偏移与长度，**不读一个字节**；它只在保存路径上，打开路径一行不改 |
| 降级可逆、分级、可见 | 新档必须**报出来**（`SaveStrategy::name()` / `reason()` / `--json` / 状态栏），且 `--save-strategy=rewrite` 能强制回到今天的行为（等价于 `--chrome=classic` 那条回退纪律） |
| AI 接口优先于插件系统 | 新档自动作用于 `--replace a:b` / `--pipe-range --in-place` / `--lines` 那几条 CLI 路径；不新增任何配置文件概念 |

---

## 8. 一句话总结

**文件系统这一侧的答案是"没有"**：`FSCTL_INSERT_FILE_REGION` 在公开 API 里不存在，NTFS 也没有块克隆
（两条独立证据），剩下的稀疏/`NO_BUFFERING`/硬链接/ADS 都只能解决边角问题 —— 其中
`NO_BUFFERING` 确实值 1.8×，值得做（已做）。
**真正的答案在保存路径自己的分类上**：把"长度变了"从"整份重写"里拆出"只动尾部"这一档，
1 GiB 文件末尾敲一个字就从 1.632 s 变成 0.7 ms（实测端到端 **2.6 ms**，多出来的 1.9 ms 是
重做日志的那次落盘）—— 那 600× 一分钱文件系统都不用出，代价是要正面回答一次
"原位写还算不算原子保存"（§4.1，用重做日志换，已落地）。

---

## 9. 落地记录（2026-11-28）

改动落在三处，全部有测试：

| 文件 | 改了什么 |
|---|---|
| `crates/core/src/save.rs` | 四档 `SaveStrategy`（新增 `TailInPlace`）、`plan()` 加两条判据、`write_segments_in_place` 泛化出 `InPlaceKind::{Equal,Tail}`、`write_undo_log`（`PDCWAL01`）与 `write_redo_log`（`PDCWAL02`）、`write_segments_rewrite` 改用 `NO_BUFFERING` 并处理尾部对齐 |
| `crates/core/src/save/sys.rs` | `create_sequential_write`（先试 `NO_BUFFERING`，失败退回缓冲）、`WRITE_ALIGN`、`is_alignment_error` |
| `crates/shell/src/{save_worker,recovery,app}.rs` | 后台保存认新档；备份改流式写（1 GiB 文档不再分配 1 GiB） |
| `benches/src/bin/save.rs` | 新增 `--only tail`（末尾追加 1 字节） |

**同一台机器、同一份 1 GiB 文件（`benchdata/s1g.bin`）、`--runs 3`，改前 → 改后**：

| 形状 | 改前 p50 | 改后 p50 | 说明 |
|---|---|---|---|
| 中间插 1 字节（全量档） | 1,632,251 µs | **1,154,335 µs** | 写侧 `NO_BUFFERING`（1.22 s → 0.68 s） |
| 末尾追加 1 字节 | 1,632,251 µs（同全量档） | **2,620 µs** | 新档，`plan_bytes=1`、`chunks_written=1` |
| 等长改 1 字节 | 233,399 µs | 188,207 µs | 数字仍被基准自己的准备步骤（复制 1 GiB 的脏页）主导，见 §0 注记 |

`--only tail` 的完整一行：

```json
{"tail":{"strategy":"tail-in-place","save_us_p50":2620,"save_us_max":4258,
         "plan_bytes":1,"bytes_written":1,"chunks_written":1,"chunks_planned":1,
         "peak_extra_bytes":4194837}}
```

**没做到的**（如实记）：

- 纯截断（文档变短）仍在全量档 —— 原因与三条出路见 §4.3，接它需要一次映射握手。
- 没有自动恢复工具：两种日志的格式写死在这里与模块文档里，恢复是"按格式读一遍再写一遍"。
  在崩溃后依赖它之前，应当先把这个小工具补上 —— 现在它是**给人看的手册**，不是自动机制。
- 状态栏只在保存成功后报档位（`已保存（只有尾部有变化，就地改写尾部：2 ms）`），
  没有"这次没走尾部档，因为……"的反向说明；判据不满足时用户看不到原因。
