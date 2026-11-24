# 阶段二进度记录（P0–P1）

> **这份文档是进行中的记录，不是阶段二验收。** 阶段二要交付「编辑与高亮」，
> 现在**一行编辑代码都还没有** —— 目前完成的两项都是在为写入路径铺地基，
> 它们不改任何用户可见行为。
>
> 数字采集时间：2026-11-24，本机（Windows 11 x64，Rust stable，`--release`）。
> 阶段一的完整验收见 [../phase-1/RESULTS.md](../phase-1/RESULTS.md)。

---

## 1. 这两项做了什么，为什么必须先做

| # | 任务 | 一句话 |
|---|---|---|
| **P0** | 测试临时目录收归仓库内 | 让 `cargo test --workspace` 从 **141 红**变成 **全绿**，否则后面每加一个测试都是假红 |
| **P1** | `PieceTree` 从 `Vec` + 前缀和换成平衡树 | 编辑要「在任意偏移插入/删除」，`Vec` 版本每次都要重写它之后所有片段的前缀和 |

**顺序理由**：P0 不是洁癖 —— 它决定了这一阶段能不能做 TDD。P1 必须在 P2（写
`Document::insert/delete`）之前，因为那时片段数还是 1，换树是零风险窗口。

---

## 2. P0：141 个失败测试的真相

**现象**：`cargo test --workspace` 报 141 个失败，全部是同一条错误：

```text
called `Result::unwrap()` on an `Err` value: Os { code: 5, kind: PermissionDenied,
message: "拒绝访问。" }
```

**第一个错误判断**：以为是测试并行导致的文件冲突。
**证伪方式**：`cargo test --lib map::tests::unchanged_file_reports_no_change -- --test-threads=1`
—— 单线程跑同一个测试**照样失败**。

**真正的规律**（本机 2026-11-24 实测）：

| 目标 | `std::fs::write`（Rust） | `[System.IO.File]::WriteAllBytes`（.NET） |
|---|---|---|
| `%TEMP%` | ✅ | ✅ |
| `%USERPROFILE%` | ✅ | ✅ |
| 仓库目录（`F:\srcs\ProjectDocs\…`） | **❌ 拒绝访问 (5)** | ✅ |
| 仓库目录 **测试二进制**（`target\debug\deps\projectdocs_core-*.exe`） | **❌ 拒绝访问 (5)** | — |

即：**编译自本仓库的测试二进制**写仓库外目录被拒，写仓库内正常；而另一个进程
（PowerShell / .NET）在同一时刻写同一目录是成功的。这是进程级的写入管控。

> **这条路走了三轮才定案**：先怀疑并行（错），再怀疑 ACL（查了，`llzx3` 是
> FullControl），最后才用「最小复现 + 换目标目录矩阵」定位到「哪一类进程能写哪里」。
> 教训：**错误信息一致（全是 5）不等于原因一致**，要构造矩阵而不是修一个试一个。

**处置**：新增 `crates/testutil`，临时文件一律落 `.pdc-tmp/<crate>/<pid>-<seq>-<name>`。

```rust
// 用法（15 处调用点都是这一行）
let file = projectdocs_testutil::TempPath::with_ext("shell/app", "content", ".txt", b"alpha\nbeta\n");
```

**验证**：`cargo test --workspace` → **426 passed / 0 failed**（17 个测试二进制），
构建零警告。

---

## 3. P1：换树与「语义零变化」的证据

### 3.1 对外契约没动

`chunks` / `total_bytes` / `piece_count` 三个入口签名与语义都不变，
**`document.rs` 与 `index.rs` 一行都没改**。这是 R1 刻意留下的约束
（「所有查询只经这三个入口，内部字段一律私有」），P1 收了它的利息。

### 3.2 读路径没有回归

| 指标 | R8 基线 | P1 之后 | 判定 |
|---|---|---|---|
| 打开 1 GiB → 首屏 | 176 µs | **174 µs** | ✅ 同一噪声带 |
| 打开 8 MiB → 首屏 | 175 µs | **158 µs** | ✅ |
| 「与文件大小无关」（核心主张） | 差 **1 µs** | 差 **16 µs**（128× 大小差） | ✅ 仍成立 |
| 打开 1 GiB → 全索引 | 213 ms | **167–195 ms** | ✅ 页缓存差异 |
| 1 GiB 索引内存 | 400 字节 | **400 字节** | ✅ 完全相同 |
| 滚动帧 p50 | 123 µs | **101 µs** | ✅ |
| 每帧读取量（与大小无关的直接证据） | 131,072 B | **131,072 B** | ✅ 完全相同 |

### 3.3 「语义零变化」靠什么证明

不是靠「测试都过了」（那些测试是 `Vec` 版本写的，它们只覆盖了原本就对的路径），
而是靠两个**随机对拍**测试：

| 测试 | 做什么 | 结果 |
|---|---|---|
| `random_edits_match_a_reference_byte_buffer` | 1000 步随机插入/删除后，树展开的字节 vs 朴素 `Vec<u8>` 模型**逐字节**相等 | ✅ |
| `random_edits_keep_chunks_consistent_with_the_model` | 300 步随机编辑中，每次再随机取 3 个区间，`chunks` 切片 vs 模型相等 | ✅ |

第二条尤其重要：`Document::read_range` 走的正是 `chunks`，而它不一定读全文。

### 3.4 三个被单测抓出来的真 bug（写在这里，因为它们是这一段的实际内容）

1. **合并时行尾数丢失**。`insert_at` 就地做「改左邻长度 + 删右邻」，而行尾数由
   另一条分支算，与 `normalize` 的口径不一致。
   **修法**：合并规则收敛到**唯一一处** `normalize_pieces`，三条插入/删除路径全部经它。
2. **`remove_range` 删多了**。逐段原地删时「下一段从哪开始」错一位：删 5 片里的
   20 字节，结果总长少了 25。
   **修法**：一次收集交叠片段 + 一次重建，**正确性只依赖一个循环**。
3. **平衡判据按字节权重判，会让正确的树报错**。`build_balanced` 按**节点数**分半，
   而片段长度能相差几百万倍 —— 一半长片段落在左边时字节权重到 80%
   （实测 `left=1932 total=2403`），但树高仍是 O(log n)。
   **修法**：判据改成按节点数（这才是构造实际保证的东西）。

> 三次都是「我以为对、单测说不」。#1 和 #2 是同一个根因的两次发作：
> **同一个语义有两份实现时，它们迟早会分叉。**

### 3.5 已知限制：每次编辑仍是 O(片段数)

**这是 P1 唯一没做到的事，必须白纸黑字写清。**

```
$ edit --path benchdata/s1g.bin --edits 2000
{"probe":"edit","file_bytes":1073741824,"edits":2000,"pieces":3000,
 "first_us_p50":8,"last_us_p50":191,"worst_us":326,"growth_ratio":21.22}
```

单次编辑 **8 µs → 191 µs（21.2 倍）**，因为插入/删除走的是「收集全部片段 → 重建」。
片段数上万时会撞 16 ms（NFR-1.5）。

**为什么没做增量旋转**：试过「就地拆分 + 局部删 + BST delete + 沿路径旋转」，
在行尾数缓存与删除下标上各错一次，两次都是单测抓出来的。当前实现只有一个循环，
正确性显然。**先有正确，再有快。**

**P3 的修复方向**：把同一事务内的多次编辑累积成**一次**规范化 —— 用户敲 10 个字符
只付一次 O(k)（而不是 10 次）。按键延迟降到 O(log n) + 一次摊薄的重建。

---

## 4. 复跑

```powershell
$env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release

# 全部 426 个测试（P0 的验收）
cargo test --workspace

# 读路径没有回归（P1 的验收之一）
cargo run --release -p projectdocs-benches --bin gen -- --path benchdata\s1g.bin --bytes 1073741824 --line-width 120
cargo run --release -p projectdocs-benches --bin open -- --path benchdata\s1g.bin --runs 30

# 编辑成本（P1 的验收之二，也是「P3 要改善什么」的基线）
cargo run --release -p projectdocs-benches --bin edit -- --path benchdata\s1g.bin --edits 2000
```

---

*本文件的每个数字都由 2026-11-24 的一次复跑产生。阶段二未完，后续 P2 起会继续追加。*
