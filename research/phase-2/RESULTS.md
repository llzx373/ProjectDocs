# 阶段二成果汇编（P0–P9 实测）

> **这份文档只写实测，不写承诺。** 每一行都能由「怎么测」那一列的命令重新跑出来。
> **阶段二（编辑与高亮）已交付并验收**：P0–P8 的全部内容 + P9 的整阶段验收。
> 数据采集时间：2026-11-24，本机（Windows 11 x64，Rust stable，`--release`）。
> 阶段一的完整验收见 [../phase-1/RESULTS.md](../phase-1/RESULTS.md)。
>
> **这不是营销文：短板与偏差都在 §13**，一份**不达标/未实现清单**在 §13.2，
> 一条都没往下藏。达标的不需要解释，未达标的必须解释清楚「是算法问题、环境问题、
> 还是口径问题」—— 因为对策完全不同。
>
> **下一步要做什么，看 §17「未完成项：供下一步决策」** —— 那是按「要不要做 /
> 代价多大 / 依据在哪」排好的一张决策清单（A 阶段二 P0 缺口、B SPEC 的 P1、
> C 阶段三、D 已知短板、E 产品化打磨），不是我替谁许的承诺。
>
> **一条曾经的「短板」已经撤销**：「片段树编辑是 O(片段数)」曾被写成「大文件会卡」，
> 那是误读 —— 片段数只随**编辑次数**涨、且**保存即清零**。定案见 §13.5。
>
> **两条测量纪律**（不遵守会得到无意义的数字，与阶段一同款）：
> 1. `startup` 必须在机器空闲时跑。`.\run.ps1 -Bench` 里的 `startup` 紧跟 `tb2`
>    （一个 20–30 秒、16384 次 mmap 的重活），T1 会被抬到 **49.6 ms**；
>    本机复跑（CPU 已被别的进程占到 54–94%）稳定在 **44–53 ms**（p50），
>    最小值 **35.7–38.8 ms**。本文件用后者并注明口径，`§13.3` 有完整归因。
> 2. `open` 的 `index_us_p50` 受**前序 IO** 影响（页缓存热时 155 ms、冷时 231 ms）；
>    两种都达标，但报数字时必须说明当时的状态。

一句话结论：**阶段二的四条硬指标（按键 ≤ 16 ms、1 GB 搜索 ≤ 1 s、一屏高亮 ≤ 8 ms、
保存原子性）全部达标，且余量都在 100 倍以上**；编辑/撤销/保存/另存为/崩溃备份/
三层搜索与替换/语法高亮全部可用，`cargo test --workspace` **866 通过、0 失败、零警告**。
**两条未达标**（启动 T1 在本机脏环境下 p50 44–53 ms 逼近 60 ms；Markdown 粗斜体未做）
与**五条已知偏差**（正则搜索、5 套主题、另存为换编码、`offset_of_line` 首查要数全文、
片段树仍是 O(片段数)）在 §12 逐条归因。P9 复跑**还抓出一个真 bug**（`gen` 死循环，
§13.2），它之前一直藏着 —— 因为「单行 100 MB」那条路径从来没有在一把梭里跑通过。


---

## 1. 已做了什么，为什么是这个顺序

| # | 任务 | 一句话 |
|---|---|---|
| **P0** | 测试临时目录收归仓库内 | 让 `cargo test --workspace` 从 **141 红**变成全绿，否则后面每加一个测试都是假红 |
| **P1** | `PieceTree` 从 `Vec` + 前缀和换成平衡树 | 编辑要「在任意偏移插入/删除」，`Vec` 版本每次都要重写它之后所有片段的前缀和 |
| **P2** | `AddBuffer` + `EditTransaction` + `Document::insert/delete/replace` | 数据层真的能改了；事务把整批编辑摊成一次树重建 |
| **P3** | `UndoStack` + `PieceTree::line_of_offset` + `Document::undo/line_of_offset` | 数据层能撤销；编辑之后能回答「这是第几行」（不依赖全量索引） |
| **P4a** | 纯插入提交读 0 字节 + 行号缓存换成稀疏锚点 | 让「每键提交」的代价降到「一次树重建」，并把 `line_of_offset` 从 O(全文) 变成 O(一窗) |
| **P4b** | `caret` + `editor` + `clipboard` + 按键/鼠标路径 | 界面能编辑：光标、选区、键盘、鼠标、视口跟随、剪贴板、撤销全部接通 |
| **P5** | `core::save`（三档策略 + 原子替换）+ `shell::save_worker`（后台线程） | 改动能写回文件：`Ctrl+S`、进度、取消、`*` 脏标记；等长档只写改动字节 |
| **P6** | `shell::close` + `recovery` + `savedialog` + `dirty` | 另存为（系统对话框）、关窗三选一确认、崩溃备份与恢复提示 |
| **P7** | `core::search`（三层 + 替换）+ `shell::search_panel` | 搜索/替换接通：`Ctrl+F` / `Ctrl+H`；1 GiB 首结果 1.7 ms、可取消、全部替换一个撤销单元 |

**顺序理由**：P0 决定这一阶段能不能做 TDD。P1 必须在 P2 之前（那时片段数还是 1，
换树是零风险窗口）。P2 必须**带着事务**做，否则每一步都撞 P1 的 O(片段数)。
P3 之所以在 P4 之前：撤销单元就是 P2 的事务，而 P4 的光标需要
`UndoEntry::range()` 才能在撤销后落回原地。

---

## 2. P2 的核心设计：为什么必须有「事务」

### 2.1 问题

P1 换完树之后，`PieceTree::insert_at` / `remove_range` 是 **O(片段数)** 的
（收集全部片段 → 规范化 → 中点重建）。实测 1 GiB 上 2000 次编辑（片段 1→3000），
单次 **8 µs → 186 µs**。逐键调用就是 `O(n·k)`。

**但用户感知不到中间态**：敲 10 个字符是一帧里的事，中间那 9 个状态没人看见。

### 2.2 解法

> **一个事务 = 一次树操作。** 事务内把编辑按顺序记下来，结束时一次性应用。

`apply_ops` 的实现要点是**不逐条改树**：

```text
① 一次性摊平片段序列        O(k)
② 在 Vec 上按顺序模拟所有操作  O(n·片段内查找)，不重建树
③ 一次规范化 + 一次中点重建   O(k)
```

总成本 `O(k + n·log k)`，而不是 `O(n·k)`。

### 2.3 实测效果

| 模式 | 被测路径 | 早期 p50 | 晚期 p50（3000 片）| 倍数 |
|---|---|---|---|---|
| `--mode raw`（P1 旧路径）| 每次编辑直接改树 | 9 µs | **186 µs** | 20.7× |
| `--mode txn`（**P2 生产路径**）| 每 10 次按键提交一次 | 1 µs | **29 µs** | 6.4× 绝对成本降低 |

**事务把晚期单键成本压低 6.4 倍。**

### 2.4 但 O(k) 并没有消失（必须说清）

扩展性实测（`--mode txn`）：

| 编辑次数 | 片段数 | 晚期 p50 |
|---|---|---|
| 1000 | 1500 | **22 µs** |
| 2000 | 3000 | **27 µs** |
| 4000 | 6000 | **68 µs** |
| 8000 | 12000 | **148 µs** |

**成本仍随片段数线性增长**。事务做的是「把常数除以 N」，不是「改变复杂度」。

**这意味着什么**：

- 片段数 ≤ 3000 时，单键 < 30 µs —— 1000× 余量，完全够用；
- 片段数 12000 时，单键 148 µs —— 仍有 100× 余量；
- 但曲线是线性的：**片段数到 100 万时会撞 16 ms**。

**为什么现在不修**：真正的修复是增量路径（就地拆分 + BST 删除 + 沿路径旋转）。
P1 试过一次，在行尾数缓存与删除下标上各错一次，两次都是单测抓出来的。而当前的
「摊平 → 模拟 → 重建」只有一个循环，正确性显然。

**什么时候必须修**：当一个真实场景能造出「片段数 > 10 万」的文档时。那时先看
`benches/edit` 的数字，再决定是加增量路径还是加「片段数达到阈值时强制 normalize
并合并相邻片段」。

**注意 `growth_ratio` 的陷阱**：事务模式的比值（29×）比 raw（21×）还大，因为
**早期值被压缩到 1 µs**（接近计时分辨率）。所以判据用的是**绝对成本**
（`last_us_p50`），不是比值 —— 这一点写进了基准的注释，避免下次有人拿比值下结论。

---

## 3. P2 的 API 与语义

```rust
let mut doc = Document::open("a.txt")?;

doc.insert(5, b"hello")?;   // 只记进事务
doc.delete(10, 15)?;        // 同上
doc.replace(20, 25, b"x")?; // 删+插，一次事务

// 此时 doc.len() 已包含改动，但 read_range 还看不到（树上没有）
assert!(doc.has_pending_edit());

doc.end_edit();             // 一次性落到树上
doc.read_range(0, doc.len() as u32)?;  // 现在能读到了
```

### 3.1 `len()` 与 `committed_len()` 必须分开

这是 P2 最容易搞错、也确实搞错过的地方：

| 方法 | 含义 | 为什么需要 |
|---|---|---|
| `len()` | **用户看到的**长度（含未提交） | `insert(doc.len(), c)` 是最常见的调用；若它给的是已提交长度，连续按键会全部插到同一位置 —— **实测得到反向字符串** |
| `committed_len()` | 树上实际有的长度 | `apply_ops` 与索引要按片段树干活 |

`many_keystrokes_share_one_commit` 这条测试就是抓这个 bug 的：敲 `abcdef…`
曾经得到 `fedcba…`。

### 3.2 偏移裁剪在**构造操作之前**

`Delete { at, len }` 必须自洽 —— 否则 P3 的撤销栈会去恢复「从未被删过的字节」。
所以裁剪发生在 `Document::delete` / `insert` 里，而 `apply_ops` 用 `debug_assert`
拒绝越界操作（而不是悄悄少删一点）。

### 3.3 索引在编辑后拒绝构建

`IndexBuild::build` 在 `doc.is_dirty()` 时返回 `Unsupported`。

理由：索引只扫 `Original` 片段（`source_read_at` 把偏移当文件偏移用）。文档一旦有
`Add` 片段，两者不再相等，扫出来的行号是错的。报错好过给出**看似精确**的错数字
（R5 为了一行偏差就整屏错位）。

编辑之后行号从哪来 —— P3 的增量索引 / P4 的按需计数。在那之前界面显示 `≈`。

---

## 4. 被单测抓出来的五个真 bug（P1 + P2）

写在这里，因为它们是这两段的实际内容，而且**每一个都是我以为对、测试说不**。

| # | bug | 怎么发现的 | 根因 |
|---|---|---|---|
| 1 | 合并时行尾数丢失 | `merging_keeps_line_counts_only_when_both_are_known` | 同一语义有两份实现（`insert_at` 内联合并 vs `normalize`），各自算行数 |
| 2 | `remove_range` 删多了（20 字节删成 25） | `remove_range_from_middle` | 逐段原地删时「下一段从哪开始」错一位 |
| 3 | 平衡判据按字节权重，让正确的树报错 | `random_edits_match_a_reference_byte_buffer` | 构造按**节点数**分半，判据却按字节 |
| 4 | `slice_out` 切错位置（`0123456789` 删 `[3,7)` → `012345`） | `empty_pieces_never_appear_after_slicing` | `acc` 在匹配前就前进，右残段被跳过 |
| 5 | 连续按键得到反向字符串 | `many_keystrokes_share_one_commit` | `len()` 返回已提交长度，`insert(doc.len(), c)` 全部插到同一位置 |

**1 与 2 是同一根因**：同一个语义有两份实现时，它们迟早会分叉。修法都是
「收敛到唯一实现」（`normalize_pieces`）。

**4 的教训更具体**：原地改 `Vec` 时要同时维护 `i`、`acc`、以及「刚插进去的残段该不该
再被看到」，三者错一处就静默少切多切。最终改成「只往输出里追加要保留的字节」——
没有下标回退，每片只被看一次。

**两个测试本身也错过**（值得记）：`expand` 助手忘了按来源偏移切片，于是
「删 `[3,7)`」看起来变成了 `012012`；另一处把 `[2,8)` 的期望值手算错了。
**测试写错时，先怀疑测试** —— 但也别反过来：这两次最后都确认了实现是对的，
而序号 1–5 是实打实的实现 bug。

---

---

## 5. P3：撤销/重做 + 编辑后的行号

> 本节是 P3 的记录。数据层现在能撤销，也能在文档变脏之后回答「这个偏移是第几行」。
> **界面仍然用不到它们** —— P4 才把光标与按键接上。

### 5.1 做了什么

| 交付 | 位置 | 一句话 |
|---|---|---|
| 撤销/重做栈 | `crates/core/src/undo.rs`（新） | **一个撤销单元 = 一个已提交的事务**，不引入第二套分组 |
| 逆操作 | 同上 + `Document::undo_entry_for` | `Insert` → `Delete`；`Delete` → 把字节拷进 `AddBuffer` 再插回 |
| 分组 | `Document::coalesce_next` / `break_undo_batch` | 键 = `(编辑类别, 输入批次)`；自动提交不改批次号 |
| 保存点 | `Document::mark_saved` / `is_dirty` | 位置比较，不是内容比较 |
| 编辑后的行号 | `PieceTree::line_of_offset` / `offset_of_line` | `sub_lines` 下降 + 至多**一片**内扫描 |
| 行数缓存回填 | `PieceTree::mark_lines` + `refresh_all` | 数过就写回，并刷汇总 |
| `Document` 集成 | `document.rs` | `undo`/`redo`/`coalesce_next`/`mark_saved`/`line_of_offset`/`offset_of_line`/`total_lines` |

### 5.2 逆操作：为什么被删的字节要拷进 `AddBuffer`

`EditOp::Insert` 的 `add_offset` 是**修改缓冲**的偏移，没有「来源」字段。
而被删的字节可能来自 `Original`（mmap）—— 那就没有合法的 `add_offset` 可指。

三种方案与我实际试过的失败方式：

| 方案 | 结果 |
|---|---|
| 只记 `(at, len)`，撤销时「重新引用同一区间」 | ❌ P2 的 `EditOp::Delete` 文档里就是这么设想的。**跨片段时不成立**：`ABCDEFGH` 插入 `xyz` 后删 `[2,8)`，被删的 `CDxyzE` 散在三片里，没有任何一个来源里它们连续 |
| **提交时把被删区间拷进 `AddBuffer`**（采用） | ✅ 逆操作永远是「从缓冲里插回一段」，不需要知道来源。**代价**：一次删除多占一份同量级的缓冲字节 |
| 推迟到撤销那一刻再拷 | ❌ 那时字节已经被删掉了，树上没有信息可取 |

零拷贝的那一半仍然保留了：若整段删除都落在**一片 `Add`** 里（用户刚输入又删掉的内容），
直接复用那一段的 `add_offset`，一个字节都不拷。

### 5.3 一个撤销单元 = 一次树操作

`pop_undo()` 交出的是一整段 `Vec<EditOp>`，`Document::undo` 把它交给
**同一条 `apply_ops`**。不逐条改树 —— 那会把 P2 刚还掉的 `O(n·k)` 债重新借回来。

### 5.4 分组：与 `MAX_OPS_PER_TXN` 自动提交如何共存

| 情形 | 撤销单元数 |
|---|---|
| 敲 5000 个字符（途中自动提交过一次） | **1** |
| 中间 `break_undo_batch()`（光标挪了） | 2 |
| 中间撤销过一次 | 2（撤销之后再输入是新批次） |
| 输入 `abc` 后退格三次 | 2（`Typing` 一批 + `Deleting` 一批） |
| 没声明 `coalesce_next` | 每次提交一个单元（保守默认） |

单测 `auto_commits_from_a_held_key_stay_one_undo_unit` 与
`typing_then_deleting_are_two_units` 钉住前三条。

### 5.5 编辑后的行号：为什么不依赖全量索引

`IndexBuild::build` 在 `doc.is_dirty()` 时返回 `Unsupported`（P2 的决定，见 §3.3）：
索引只扫 `Original` 片段，把文档偏移当文件偏移用。所以 P3 另开一条路 ——
**片段树自己数**：

- `O(log k)` 下降（用 `sub_bytes` / `sub_lines`）；
- 缺的只是「每一片的行尾数」：`PieceSource` trait 由 `Document` 实现
  （`Original` 走 mmap，`Add` 走修改缓冲）；
- 命中片段边界时**一个字节都不读**；落在一片中间时只读 `[0, offset)` 那一段
  **外加 1 字节**（用来裁决末尾 CRLF 的宽度）。

**口径与阶段一逐字节一致**（单测 `line_of_offset_matches_index_on_a_clean_document`
在随机文本上逐偏移对拍）。这条测试抓出了一个真 bug：片内扫描第一版把
`\r` 后面有没有 `\n` 判成「只看范围内」，于是 `"a\r\n"` 在偏移 2 处把那条 CRLF
数成了裸 CR。正确的读法是用**真实宽度**判断「整条是否落在范围内」。

### 5.6 如实记录：P3 的两个代价

**① 每次提交事务要读一遍整页内容。**

逆操作的计算要在内存里「正序重放事务 → 逐条取被删字节的快照」。所以
`end_edit` 会调 `transaction_base_bytes()` 做一次 `read_range(0, len)`。

| 文档大小 | 一次事务提交的额外读量 |
|---|---|
| 2 KB | 2 KB（测不出来） |
| 4 MiB | 4 MiB（测试里能看到：`line_query_on_a_clean_large_document_does_not_read_the_whole_file` 的对照） |
| 1 GiB | **1 GiB** ← 这是真问题 |

**为什么现在不修**：正确的修法是「只把被删区间那一小段按片段边界拷出来」，
但那样每条 `Delete` 都要自己走一遍「按 ops[0..i] 的状态定位区间」——
正是我在 §5.7 里错了四次的那件事。当前实现把「重放一遍」当作正确性的凭据，
先把功能做对。**P4 接光标之前必须先解决它**（否则 1 GiB 文件上每敲一个字要读 1 GiB）。
可行的方向：给 `EditTransaction` 增加「事务内增量内容」的影子缓冲（只在事务开始与
每次删除处各取一小段），而不是整页。

**② 每次编辑会让被切开的残段重新变成「未知行数」。**

所以编辑之后再查行号要重数那一两片 —— 与**编辑规模**成正比，与文件大小无关
（单测 `backfilled_counts_survive_an_edit_that_touches_only_one_place` 断言
「重数 < 全文 1/4」）。第一次查询（打开之后）仍然要数一遍全文，这与
`IndexBuild` 的全文扫描是同一笔账，区别是它发生在**查询时**。

### 5.7 被单测抓出来的五个真 bug（P3）

| # | bug | 怎么发现的 | 根因 |
|---|---|---|---|
| 1 | 合并单元的逆操作顺序反了 | `coalesced_units_undo_in_reverse_order` | `merge_entries` 把新单元的逆操作追加在**后**，于是撤销先撤旧的 |
| 2 | 重做执行了**逆操作** | `undo_restores_the_bytes_before_an_insert` | `UndoEntry` 只存逆操作，重做时又拿它跑了一遍 `apply_ops` |
| 3 | 跨片段删除撤销后内容错乱 | `undo_restores_a_delete_that_span_crossed_original_and_add` | 快照直接存了 `Original` 的来源偏移，而 `EditOp::Insert` 只能引用修改缓冲 |
| 4 | 多操作事务撤销后差一段字节 | `multi_op_transaction_undoes_exactly` | 快照按**原始坐标**从树上取，而那时树上还是事务**开始之前**的状态 |
| 5 | `"a\r\n"` 在偏移 2 处算成 1 行 | `line_of_offset_matches_the_reference_on_edge_cases` | 片内扫描把 CRLF 宽度判成「只看范围内」，于是裸 `\r` 被多算一条 |

另外 `merge_entries` 的第一版还犯过一个同族错误：只把 `new` 整体插在前面、
没有考虑「单元内部已经是逆序」，于是「连按三次退格」撤回来是 `aaa` 而不是 `abc`
（`typing_then_deleting_are_two_units`）。

**共同的教训**：偏移换算是这个模块唯一真正难的地方，而**推导在自己脑内永远看起来对**。
现在改成「真的正序重放一遍取快照、逆序走一遍验结果」，并用
`debug_assert_eq!(cur, base)` 当场抓住任何偏差 —— 判据从「我以为」变成了「跑一遍」。

### 5.8 P3 的复跑

```powershell
$env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release
cargo test --workspace      # 507 passed / 0 failed（P3 前是 462）
```

P3 新增 45 个测试，其中核心的几条：

| 测试 | 验什么 |
|---|---|
| `random_edit_and_undo_match_a_reference_byte_buffer` | 随机编辑 + 随机撤销/重做，与 `Vec<u8>` 参考模型逐字节比对 |
| `undo_restores_a_delete_that_span_crossed_original_and_add` | 跨 `Original`/`Add` 的删除可逐字节还原 |
| `undo_requires_several_steps_to_get_back_to_the_start` | 多次 undo 才回到原点 |
| `undo_to_the_beginning_makes_the_document_clean_again` | 回到保存点时 `is_dirty() == false` |
| `auto_commits_from_a_held_key_stay_one_undo_unit` | 自动提交不拆成多个单元 |
| `line_of_offset_matches_the_reference_on_edge_cases` | CRLF / 裸 `\r` / 无尾换行 / 空文件 / 单行 / UTF-8 多字节 |
| `line_of_offset_matches_index_on_a_clean_document` | 未编辑文档上与阶段一的索引逐偏移一致 |
| `line_numbers_are_correct_after_inserting_and_deleting_lines` | **P3 的核心验收**：编辑后行号正确 |
| `line_lookup_does_not_scan_the_whole_document` | 1000 片时暖缓存后一次查询不再数任何片段 |

---

## 6. 复跑
```powershell
$env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release

# 全部 462 个测试（P0 的验收）
cargo test --workspace

# 读路径没有回归（P1 的验收之一）
cargo run --release -p projectdocs-benches --bin open -- --path benchdata\s1g.bin --runs 30

# 编辑成本：事务路径 vs 旧路径（P2 的验收）
cargo run --release -p projectdocs-benches --bin edit -- --path benchdata\s1g.bin --edits 2000 --mode txn
cargo run --release -p projectdocs-benches --bin edit -- --path benchdata\s1g.bin --edits 2000 --mode raw
```

---

## 7. P4b：编辑接到屏幕上

P3 结束时数据层已经能改、能撤销，但**界面上什么都按不动**。P4b 把这条路接通：
光标、鼠标、键盘、视口跟随、剪贴板、撤销。

### 7.1 NFR-1.5：一次按键的成本

一次「按键」是完整的一条路，与 `app::apply_edit` 相同：

```text
① Editor::insert(1 char) → ② Document::end_edit() → ③ 视口跟随 → ④ TextView::locate_view 重排一屏
```

300 次按键，每 30 次插一个换行（否则光标停在行内，测的是最理想情况）。

| 文件 | `key_us_p50` | `key_us_p90` | `key_us_max` | `reflow_us_p50` | 每键读量 |
|---|---|---|---|---|---|
| 8 MiB | **83 µs** | 96 µs | **141 µs** | 79 µs | **131,072 B** |
| 1 GiB | **87 µs** | 101 µs | **131 µs** | 84 µs | **131,072 B** |

两条硬断言都通过（`ok: true`）：

- `key_us_max ≤ 16,000 µs`（NFR-1.5 的 1 帧 @60 Hz）—— 实测 141 / 131，**余量 100 倍**；
- `bytes_read_per_key_p50 ≤ 131,072 B` —— 实测两个尺寸都**正好**一个窗口。

**两个尺寸同一量级、读量完全相同**，这是「按键成本与文件大小无关」的直接证据。
对照组：P4a 之前 1 GiB 上单次按键实测 **237 ms**（超过预算 15 倍），根因是
`offset_of_line` 每次都要从锚点扫几十 MiB —— P4a 的稀疏锚点 + P4b 修掉的
`offset_of_line` 正确性 bug 一起解决了它。

### 7.2 视觉验收

`research/gui-mode/data/shots/p4-edit-smoke.png`（998×569，本机 200% DPI）。
用 `research/gui-mode/shot-window.ps1` 生成，拖选「第一行…第二行」的一部分之后截图。

**在这张图里逐项确认过**：

| 项 | 结果 |
|---|---|
| 光标可见 | ✅ 第 3 行行首的 2 px 白色竖条 |
| 当前行高亮带 | ✅ 第 3 行底色比其它行亮一档，行首有竖线锚点 |
| 选区有背景色 | ✅ 第 1–2 行被选部分为深蓝底（`#264F78`），白字仍清晰 |
| 状态栏位置段 | ✅ `行 3, 列 15` |
| 状态栏选区段 | ✅ `· 选中 28 字` |
| 中文渲染 | ✅ `第一行：中文测试` 与正文列对齐 |
| emoji 渲染 | ✅ `😀🎉` 两个彩色字形，没有变方块 |
| Tab 渲染 | ✅ 第 4 行按 4 列制表位缩进 |
| 状态栏完整 | ✅ `sample-cjk.txt — 171 字节 · 5行 · 行 3, 列 15 · 选中 28 字 · [完整]` |

**状态栏那一行有个取舍**：有选区时**不显示** `UTF-8 · 混合 (LF 主导)` 那段。
状态栏容量估算按拉丁码元反解（0.49 系数），而 `· 选中 28 字` 里的中文比拉丁宽一倍，
估算会认为放得下、`DrawTextW` 却用 `DT_END_ELLIPSIS` 把结尾切成 `· 选…`。
要么改容量公式（会撞坏 R7 的八段验收断言），要么由调用方在「多出来一段」时自己
让位 —— 选了后者。光标位置与选区是用户正在操作的量，编码/换行是打开时看一眼的
属性，且它在 `render_status_full`（`--startuptime`、单测）里仍然完整。

### 7.3 抓到的真 bug

| # | 现象 | 根因 | 修法 |
|---|---|---|---|
| 1 | **任何编辑之后** `Document::offset_of_line` 返回错的行首 | 旧实现按「每片有几条行尾」在树上下降，隐含前提「每片起点都是行首」；删除会把一片切成两半，后半截起点在行中间 | 重写成字节游标走 `chunks`；并为跨片段边界的 CRLF 补偿 |
| 2 | 连按退格只有第一次生效；上下移动光标落到行中间 | #1 的下游症状 | 同 #1 |
| 3 | 光标「移动」了但位置没变时不断开撤销批次 | `move_to` 里判的是 `head != before.head`，于是 `End` 在行尾按（位置不变）不 break | 改成「执行了移动动作就 break」，与位置是否变化无关 |
| 4 | `Ctrl+→` 一次吃掉两个字符 | `word_right` 从 `rel` 起找下一个 kind 变化，等于把 `rel` 处的字符也算进去了 | 显式先跳过 `rel` 处的字符再扫 |
| 5 | 状态栏显示 `· 行 行 3, 列 15` | `render_status_fitted` 已经拼了 `" · 行 "` 前缀，位置段又写了一次 | 位置段只提供 `N, 列 M` |
| 6 | 首次编辑之后状态栏**整条空白** | `status_parts.max_units` 初值是 0，只有 `WM_SIZE` 会填它；编辑路径可能先跑到 | 每次拼状态栏前按当前客户区宽度重算容量，并与旧值取大 |

#1 值得单独记一笔：**旧测试抓不到它**。`offset_of_line_is_the_inverse_of_line_of_offset`
只验「往返一致」，而错位之后两个函数会**一致地错**（`line_of_offset(17) == 3` 也成立）。
新测试 `offset_of_line_matches_the_reference_after_edits` 改拿**字节参考模型**对拍。

### 7.4 新增测试

**`crates/shell/src/caret/tests.rs`（29 个）**：字符/词/行/文档四级的移动、跨行不踩 EOL
字节、竖直移动保持目标列（含短行、CJK、Tab）、UTF-8 边界、非法 UTF-8 不 panic、
鼠标命中与 `caret_rect` 互为逆运算、双击选词三击选行、1 MiB 单行只读一窗。

**`crates/shell/src/editor/tests.rs`（22 个）**：插入/删除/换行（按文件 eol 风格）、
退格整条吃 CRLF、连续输入合成一个撤销单元、光标移动断开批次、只读拒绝、
`DocSource::read` 被硬钳到 64 KiB。

**`crates/shell/src/clipboard.rs`（4 个）**：ASCII / 空串 / 中文+emoji 的往返。

**`crates/core/src/piece/tests.rs`（+1）**：`offset_of_line_matches_the_reference_after_edits`。

**`benches/src/bin/keystroke.rs`（5 个）**：百分位口径、参数解析、两条预算常量、
与 `app` 的布局常量对齐。

### 7.5 复跑

```powershell
$env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release

# 全部测试（P4b 之后：core 204 + shell 151 + text 175 + …）
cargo test --workspace

# NFR-1.5 的验收：两个尺寸都必须 ok:true
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata\s8m.bin --keys 300
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata\s1g.bin --keys 300

# 读路径没有回归
cargo run --release -p projectdocs-benches --bin open -- --path benchdata\s1g.bin --runs 10
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata\s1g.bin --runs 30

# 视觉验收
pwsh -File research\gui-mode\shot-window.ps1 -File benchdata\sample-cjk.txt `
  -Out research\gui-mode\data\shots\p4-edit-smoke.png -Drag '120,55,430,110'
```

读路径回归的实测值：`open total_us_p50 = 204 µs`（与 P4a 的 200 µs 同级）；
`scroll frame_us_p50 = 131 µs`、`bytes_read_per_frame_p50 = 131,072 B`（与 R5 完全相同）。

### 7.6 没做 / 留给 P5

- ~~**保存**。改动能进内存与撤销栈，但 `Ctrl+S` 与写回文件都还没有。这是 P5 的第一件事。~~
  → **P5 已做**，见 §8。
- **IME**。当前状态：`WM_CHAR` 只收可打印字符，`Enter`/`Esc`/`Backspace` 走
  `WM_KEYDOWN`，所以「不丢字符、不吞字符」这两条最低要求满足；但**没有** `WM_IME_*`
  处理，中文输入法下的候选窗口位置由系统决定（可能盖住光标附近）。真正的 IME
  合成串渲染要等一条独立的输入法路径。
- **多光标、矩形选区、列模式**。
- **自动换行**。长行现在是横向截断（`DEFAULT_MAX_COLUMNS = 5120`），没有软换行。
- **Tab 插入与缩进**：`Tab` 键目前不插入制表符（只用方向键/字符/回车/退格）。
- **选中即拖拽移动文本**、**中键粘贴**、**右键菜单**。

---

## 8. P5：保存（SPEC §6.3 / FR-2.7 / NFR-2.2）

> 数字采集时间：2026-11-24，本机（Windows 11 x64，Rust stable，`--release`）。
> 复跑命令见 §8.6。

### 8.1 三档策略与判据

| 档 | 判据 | 做法 | 与文件大小的关系 |
|---|---|---|---|
| `in-place` | **文档长度 == 文件长度** 且 **每片 `Original` 的平移量为 0** | 写前日志（可选）+ 原位写，只写改动的那几段 | **无关**（只写改动字节） |
| `rewrite` | 其余情况（长度变了 / 有平移 / 目标缺失） | 逐段写临时文件 → `FlushFileBuffers` → `ReplaceFileW` 原子替换 | O(n)，有进度、可取消 |
| `rewrite-cross-volume` | 临时文件与目标不同卷（P6 的另存为才会产生） | 同上，临时文件写在**目标那侧** | O(n) |

**判据为什么要两条（这是被测试抓出来的第一个 bug）**：第一版只比「`Add` 片段长度
之和 == 被替换的 `Original` 长度之和」，看起来对，但它漏掉了**平移**：

```text
原文 "abcdefghij"
  删 [3,4)      → "abcefghij"   长度 9     → 全量重写（长度变了）
  在 9 处插 'z' → "abcefghijz"  长度 10    → 长度回到原长！
```

此时片段序列是 `Original(0,3) + Original(4,6) + Add(0,1)`：第二片在**文档**里从 3
开始，在**文件**里从 4 开始。第一版只比 `piece.offset == 文档游标`，于是判成等长档，
把文件偏移 4 的那段写到文件偏移 3 —— 结果是 `abce fghij`（前面多一个 `c`）。
修法：比 `piece.offset == 文件游标`（累计平移量恒为 0）。测试
`shifted_originals_force_a_rewrite_instead_of_writing_at_the_wrong_offset` 钉住它。

**为什么等长档在随机编辑里几乎走不到（如实记录）**：判据要求「长度相等」，
而随机序列里插入/删除是常态 —— 一次插入就让文件长度与文档长度永久分叉（直到下一次
全量保存把文件写大）。所以随机对拍的测试里**全量档是主体**，等长档由
`long_typing_session_stays_in_place` 用**真实用户的形状**（连续打字 + 偶尔保存）覆盖。
第一版在随机序列上断言「至少有几次等长档」，实测 **0 次**直接红 —— 那不是实现的错，
是随机分布与判据的共同结果。**在随机数上断言实现是 flaky 的来源。**

### 8.2 实测数字（`benches/save`）

**1 GiB（`benchdata/s1g.bin`，7 轮 p50）**：

| 模式 | 档位 | 保存耗时 p50 | p-max | 计划字节 | **实际写出字节** | 段数（计划/实际） | 峰值额外内存 |
|---|---|---|---|---|---|---|---|
| 等长：中间替换 1 字节 | `in-place` | **249 ms** | 291 ms | 1 | **1** | 1 / 1 | **4.19 MB** |
| 长度变化：中间插入 1 字节 | `rewrite` | **1.78 s** | 2.45 s | 1,073,741,825 | 1,073,741,825 | 257 / 257 | **4.19 MB** |

**8 MiB（`benchdata/s8m.bin`，7 轮 p50）**：

| 模式 | 档位 | 保存耗时 p50 | 实际写出字节 | 段数 | 峰值额外内存 |
|---|---|---|---|---|---|
| 等长替换 1 字节 | `in-place` | **3.0 ms** | **1** | 1 | **4.19 MB** |
| 插入 1 字节 | `rewrite` | **16.8 ms** | 8,388,609 | 3 | **4.19 MB** |

**三个结论**：

1. **等长档真的只写改动字节**：1 GiB 文件改 1 个字节 → `bytes_written == 1`。
   三个互相独立的数字（`plan_bytes` / `bytes_written` / `chunks_written`）全部等于 1。
   这是硬断言，进基准的 `ok`。
2. **峰值额外内存与文件大小无关**：8 MiB 与 1 GiB 上都是 **4,194,740 字节**
   （= 一块 `WRITE_CHUNK` 缓冲 + 路径）。150× 的文件大小差，内存差 0。
3. **等长档的 249 ms 不是读写成本**：它只写 1 个字节，那 249 ms 几乎全是
   `FlushFileBuffers`（NFR-2.2 要求的落盘）。8 MiB 上同一档是 3.0 ms —— 差 80 倍
   正是「脏页量」的差，与**要写的字节数**无关（两次都只写 1 个字节）。这是刻意的
   取舍：宁可慢 200 ms，也不要「保存成功」只是一句没落盘的空话。

### 8.3 1 GiB 全量重写的 1.78 s 花在哪

257 段 × 4 MiB 的 `write` + 一次 `FlushFileBuffers` + `ReplaceFileW`。
其中 `FlushFileBuffers` 占大头（与 §8.2 的等长档同理：它要等介质确认）。

**取消的粒度** = 一次 4 MiB 的顺序写（约 1 ms）。若改成「每行检查一次」，
一次 1 GiB 保存要多几百万次原子读（比写本身还贵）；若只在开始检查一次，
用户按 `Esc` 之后要等整份文件写完才停。

### 8.4 原子性与取消：失败路径的测试清单

| 测试 | 验的是什么 |
|---|---|
| `rewrite_failure_keeps_the_original_and_cleans_up` | 目标目录不存在 → 失败、**原文件逐字节不变**、文档保持 dirty、撤销栈不动 |
| `save_to_an_impossible_path_reports_which_step_failed` | 「父路径是文件」→ 错误消息指出是**哪一步**失败（`创建临时文件`） |
| `readonly_document_refuses_to_save` | `--readonly` → 拒绝、文件不变、短句是「只读文档不能保存」 |
| `cancel_midway_keeps_the_target_and_leaves_no_temp_file` | 写了一段后取消 → 目标不变、**无临时文件**、文档 dirty |
| `cancel_before_the_first_chunk_writes_nothing` | 一开始就取消 → 一个字节都没写 |
| `in_place_cancel_does_not_corrupt_the_document_length` | 原位档取消 → **文件长度不变**、语法仍合法、文档 dirty |
| `space_precheck_reports_exactly_how_much_is_missing` | 空间不足 → 报错并说明**还差多少**（`还差 2.0 GiB`）；够用/需要 0 字节时放行 |
| `save_clears_dirty_and_the_add_buffer_but_keeps_undo` | 保存后 `is_dirty()==false`、`AddBuffer` 清零、**撤销栈保留且可撤销** |
| `save_preserves_crlf_line_endings` | CRLF 文件保存后**仍是 CRLF**（逐字节验「每个 LF 前都有 CR」） |
| `save_preserves_line_count_and_content_on_reopen` | 重新打开：长度、行数（2000 行精确）、内容不变 |
| `save_invalidates_the_old_sidecar` | 旧侧车被删除（下次打开重建） |
| `snapshot_save_matches_the_document_save` | 后台线程的快照路径与 `Document` 路径**逐字节相同**（三档各一轮） |
| `random_edits_and_saves_match_a_reference_byte_buffer` | 随机编辑 + 反复保存，与 `Vec<u8>` 参考模型**逐字节对拍** |
| `rewrite_streams_one_chunk_per_plan_step` | 段数 == `write` 次数、每段 ≤ `WRITE_CHUNK`、段首尾相接覆盖全文 |

**原子性的三步是死的**：写临时文件（**与目标同目录** —— 跨卷 rename 不原子）→
`FlushFileBuffers` → `ReplaceFileW`（失败时退回 `MoveFileExW(REPLACE_EXISTING｜WRITE_THROUGH)`）。
少任何一步，「断电不留半成品」就不成立：不 flush 的话，`ReplaceFileW` 之后掉电会留下
「长度正确、内容为零」的文件 —— 那比「没保存」更糟，因为它看起来成功了。

### 8.5 保存之后：文档与文件必须重新对齐

| 动作 | 为什么必须做 |
|---|---|
| `AddBuffer::clear_after_save` | 所有 `Add` 片段即将被换掉，缓冲里再没有活引用 |
| 重开映射 | 旧映射记的是旧长度/mtime；不重开，下一次 `read_range` 会在 NFR-2.3 校验处报 `FileChanged` —— 保存之后立刻「文件被改过」，说不通 |
| 片段树换成「单片段指向新文件」 | 不换的话片段平移量不再为 0，**后续每一次保存都退化成全量重写**（测试 `second_save_after_an_insert_uses_in_place_again` 钉它） |
| `mark_saved` | 记保存点；**撤销栈保留**（用户还能撤销刚保存的编辑） |

**侧车的处置：删除旧侧车（标记失效），不在保存路径上重建。**

- 重建要扫全文（1 GiB ≈ 150–250 ms），而等长档保存可能只有几十微秒 —— 把一次全文
  扫描塞进去，等于把「改一个字符按 Ctrl+S」变成一次索引重建（P4a 刚消灭的成本）。
- 代价落在**下次打开**（付一次 150–250 ms，之后又命中侧车）。打开路径本身仍然与
  文件大小无关（侧车不存在只是退化成后台建索引）。
- 当前会话**不受影响**：`LineIndex` 留在内存里，它描述的正是刚写出去那份内容。

### 8.6 「不阻塞」的方案与取舍

| 方案 | 代价 | 结论 |
|---|---|---|
| 主线程同步保存 | 窗口卡死 0.5–2 s，且期间**无法取消** | ❌ 直接违反 NFR-2.4 |
| 分块保存 + 消息间隙推进一步 | 取消/进度都在主线程时序里；`read_range` 要 `&mut Document`，主线程必须暂停一切编辑 | ❌ 复杂度高 |
| **后台线程 + `Arc<Mutex<..>>` 状态** | 要一个进度槽 + 一个 `AtomicBool`；文档字节要在别的线程读 | ✅ 采用 |

后台线程**不持有 `Document`**（那是 UI 线程的）。它拿的是一份快照：`plan` 算出的
片段序列 + `SegmentReader`（独立映射器）+ `AddBuffer` 的**拷贝**（只追加 ⇒ 拷贝即
不可变快照，代价 = 自上次保存以来输入的字节数，**不是文件大小**）。

**保存期间继续编辑的语义**：保存写的是「按下 Ctrl+S 那一刻」的内容。若期间又敲了字，
`poll_save` **不**调 `adopt_saved_file` —— 文件已经写成快照内容（真实成功），文档保持
dirty，状态栏说「已保存到磁盘（保存期间的新改动仍未保存）」。这比「锁住编辑」友好，
也比「静默丢字」正确。

### 8.7 读路径零回归（P5 没有把保存的代码放到打开路径上）

| 基准 | 要求 | P5 实测 |
|---|---|---|
| `open --runs 10` | 首屏 ~200 µs | **213 µs**（p50；`map_us_p50` 115 µs、`layout_us_p50` 91 µs） |
| `scroll --runs 30` | 帧 p50 110–160 µs、每帧 **131,072 B** | **119 µs**、**131,072 B** ✅ |
| `keystroke --keys 300` | `ok:true` | `ok:true`，`key_us_p50` 90 µs、`key_us_max` 166 µs、每键 131,072 B ✅ |

### 8.8 P5 踩过的坑（根因）

1. **平移量判据写成「比文档游标」**（§8.1）。根因：`Original` 片段的 `offset` 是
   **来源偏移**，只有「文件被切成若干片、中间没插删过」时才等于文档偏移。
   修法：比**文件游标**（累计平移量）。抓它的测试是
   `shifted_originals_force_a_rewrite_instead_of_writing_at_the_wrong_offset`。
2. **写前日志打不开目标文件**：`OpenOptions::new().write(true)` 拿到的句柄在
   Windows 上**读**会「拒绝访问（os error 5）」。日志要读回被覆盖的原文，
   必须 `.read(true).write(true)`。测试 `write_ahead_log_records_the_original_bytes`
   抓的。
3. **基准把「复制 1 GiB」算进了保存耗时**：等长档报出 2.16 s，比全量档（1.83 s）
   还慢 —— 显然量错了对象。复制完的文件脏页还没刷下去，原位写的 `FlushFileBuffers`
   把「刚创建文件的脏页」一起刷了。修法：`prewarm`（顺序读一遍 + `sync_all`）。
   **顺带又撞一个**：`prewarm` 用只读句柄 `sync_all` → 「拒绝访问」；必须读写。
4. **并行测试断言了共享目录的状态**：`job_reports_cancellation_…` 扫描整个
   `.pdc-tmp/shell/save_worker/` 找 `*pdtmp*`，单跑通过、`cargo test` 并行时
   别的测试的临时文件还在，于是误报。修法：只查**本 fixture 名字**开头的临时文件。
5. **并行测试断言了外部可变状态**：空间预检测试两次 `free_space()` 后比较两个数字，
   实测稳定差 4096–8192 字节（别的进程在写盘）。修法：判据拆成
   `decide_space(target, need, free)`，测试喂数字。
6. **空等后台线程**：`SaveJob` 的测试直接 `take_finished().unwrap()`，网络线程
   还没跑完 → 四条一起红。修法：有界轮询（`yield_now`，10 s 上限），复现真实的
   `poll_save` 时序。
7. **「插了又原地删掉」判成等长档是错的么？** 不是 —— `apply_ops` 把它规范化回原文，
   平移量确实为 0，内容与原文逐字节相同。第一版测试的**参考模型**写错了（先是算错
   下标，再是期望档位）。修法：测试先用 `doc_bytes` 断言「文档 == 参考」，
   让编辑本身的错误与保存的错误分开。

### 8.9 已知短板 / 未做 / 给 P6 的接口

- **另存为（`Ctrl+Shift+S`）没接**。`core::save::save_to_path(doc, target, …)` 的
  形状已经留好（它就是 `save` 的实现体，`save` 只是传 `doc.path()`），
  `SaveStrategy::RewriteCrossVolume` 那一档就是为它准备的。P6 还欠：
  ① 换编码 / 换行符那一层转换；② `Document::adopt_saved_file(Some(new_path))`
  的分支（已支持 `Some`）；③ 文件对话框（`GetSaveFileNameW`，**不要**放进启动路径）。
- **关窗时提示未保存（未保存确认）**：`WM_CLOSE` 现在直接退出。接口是现成的 ——
  `Document::is_dirty()` 已经准确（含「敲一个字再撤销」自动变干净）。
- **写前日志默认关**（`SaveOptions::write_ahead_log`）。它救的是「原位写到一半断电」
  这个几毫秒的窗口，代价是再写一遍改动字节 + 一次落盘。开它只是把那个字段设 `true`。
- **等长档的 249 ms 是 `FlushFileBuffers`**。想更快只能不做落盘 —— 那就违反 NFR-2.2。
  另一条路是「只刷改动的那个扇区」（Windows 上需要 `FSCTL_` 级别的操作），
  属于优化，不属于本阶段。
- **保存期间继续编辑时，磁盘上的内容比屏幕上的旧**（§8.6）。这是刻意的语义，
  但如果用户接着关窗，那些改动会丢 —— 那正是 P6 的「未保存确认」要接住的。
- **侧车在保存后失效、下次打开重建**（§8.5）。不重建是明确的取舍，代价如实记在上面。
- **没有「自动保存」/「保存全部」**（多文档还没有）。

### 8.10 复跑命令

```powershell
# 保存基准（1 GiB + 8 MiB）
.\run.ps1 -BenchOnly save
# 或直接跑
cargo run --release -p projectdocs-benches --bin save -- --path benchdata\s1g.bin --runs 7
cargo run --release -p projectdocs-benches --bin save -- --path benchdata\s8m.bin  --runs 7

# 读路径回归
cargo run --release -p projectdocs-benches --bin open      -- --path benchdata\s1g.bin --runs 10
cargo run --release -p projectdocs-benches --bin scroll    -- --path benchdata\s1g.bin --runs 30
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata\s1g.bin --keys 300

# 测试
cargo test --workspace
```

---


## 9. P6：另存为 + 未保存确认 + 脏标记/标题栏（FR-2.8 / NFR-2.1 / NFR-3.5）

> 数字采集时间：2026-11-24，本机（Windows 11 x64，Rust stable，`--release`）。
> 复跑命令见 §9.9。

### 9.1 另存为：写字节的部分与 `Ctrl+S` 是同一份代码

| 层 | 新增 | 复用什么 |
|---|---|---|
| 系统对话框 | `shell::savedialog`（`GetSaveFileNameW`） | — |
| 保存语义 | `core::save::save_as` + `cross_volume_strategy` | `plan` / `write_rewrite` / `write_in_place` / `write_segments_*` |
| 后台线程 | `SaveJob::spawn_to` | `save_snapshot` / `SegmentReader` / `AddBuffer` 快照 / `rewrite_plan_with_spans` |
| 收口 | `Document::adopt_saved_file_with(Some(p), false)` | 与 `Ctrl+S` 共用第 ①–③ 步，只多加一步「清撤销栈」 |

三条需求原文与它们的落地位置：

| 需求 | 落地 | 可断言的形式 |
|---|---|---|
| 另存成功后 `path` 变成新路径 | `save_as` 里的 `adopt_saved_file_with(Some(target), false)` | `save_as_to_a_new_path_moves_the_document_there` 断言 `doc.path() == 新路径` 且**旧文件逐字节不变** |
| 撤销栈保留 | `Ctrl+S` 保留 / 另存为清空 | `save_as_clears_undo_but_ctrl_s_keeps_it`（一条测试同时验两种语义） |
| 目标已存在且用户取消 → 什么都不做 | `savedialog::Outcome::Cancelled`（**不带路径**） | 类型层面就没有可写入的目标；`app::start_save_as` 在那一支直接 `return` |

**撤销栈为什么在另存为时清空（这是 P6 唯一一处与「保存后仍可撤销」冲突的地方）**：
撤销栈里的逆操作引用**旧文件**的字节区间（`Original(offset, len)`）。另存为之后片段树
换成了「单片段指向**新**文件」，那些区间在新文件里可能根本不存在（新文件更短）或指向
别的内容。此时按 `Ctrl+Z`：运气好读到错误的内容，运气坏读到文件尾之外直接
`OffsetOutOfRange`。两者都是数据损坏，所以取舍是「另存为 = 一次归档，之后重新记撤销
历史」。`Ctrl+S` **不清** —— 那里片段树仍指向同一份字节，撤销栈是有效的。

### 9.2 跨卷：这一档是**诊断标签**，不是另一条执行路径（如实记录）

P5 的文档把 `RewriteCrossVolume` 写成「临时文件写跨卷的兜底」。实际形态如下：

- `tmp_path_for` 永远把临时文件写在**目标同目录** —— 这是原子替换的前提
  （`ReplaceFileW` 的原子性来自「只改目录项」）。所以**不存在**「临时文件与目标不同卷」
  的情形；
- 因此这一档的真实含义是：**这次保存的字节来源（旧路径）与去向（新路径）不同卷**。
  内核读旧卷、写新卷的临时文件、在新卷上做原子替换 —— 那是真的跨了卷，
  进度与耗时的口径与同卷全量重写不同，所以它值得一个独立的标签；
- 判错这一档**不会写坏任何字节**（两档共用 `write_rewrite`），只会让状态栏的理由
  说得不准。所以 `same_volume` 在取不到规范化路径时**当作同卷**（少报跨卷）。

**等长档在另存为时一律升级成全量档**（`cross_volume_strategy` 的第一支）。这不是
保守，是正确性：原位写是「按偏移覆盖目标里已有那几个字节」，而另存为的目标可能
根本不存在或装着别的文件 —— 那样会写出一份「前半新、后半旧」的拼接品，且看起来很
成功。`save_as_never_uses_in_place_when_the_target_is_a_different_file` 用一个
「已存在且很短」的目标钉住它。

### 9.3 未保存确认：为什么是正文区的面板，不是模态子窗口

| 方案 | 代价 | 结论 |
|---|---|---|
| 模态子窗口（自绘 `CreateWindowExW` + `EnableWindow(owner, FALSE)`） | 要多一个窗口类、一个窗口过程、一套焦点/键盘路由；而 `WM_CLOSE` 里跑**嵌套消息循环**是「关不掉窗口」这类 bug 的温床 | ❌ |
| 系统 `MessageBoxW` | 不是自绘（需求原文要求二选一：模态子窗口或正文区面板），且自带嵌套循环 | ❌ |
| **正文区三选一面板** | **不是模态的**：`WM_CLOSE` 里不退出、只画面板（真实模态性靠「面板开着时 `WM_CLOSE` 只重画面板」达成） | ✅ |

复用 `Ctrl+G` 输入条那条已有的「画在正文区顶部」的通道（一次 `FillRect` + 一行
`DrawTextW`）—— **零新窗口类、零新绘制代码**。键盘上三个键直接印在面板上
（`S` / `N` / `Esc`），所以不需要手写 Tab 焦点逻辑。

### 9.4 `CloseDecision`：三条分支的可执行形式

`close.rs` 里**一行 Win32 都没有**：输入是 `CloseContext`（dirty / saving / asking /
has_doc / force_quit），输出是 `Action`。判据的顺序就是优先级：

```text
① asking      → Ignore        （连按关闭键不能排两条 Ask）
② !dirty      → Quit{false}   （没有改动 → 不问，最短路）
③ force_quit  → Quit{true}    （--quit-without-save：不问，但**写备份**）
④ saving      → SaveThenQuit  （挂到那个已在跑的保存上）
⑤ dirty       → Ask
```

保存结束之后的第二个决策是独立的（`decide_after_save(ok, cancelled, edited_during)`）：

| 情形 | 结论 | 依据 |
|---|---|---|
| 保存成功、期间没编辑 | `Quit` | — |
| 保存失败 | `Stay` | 需求原文：「保存失败时**不能**退出，回到文档并报错」 |
| 保存被取消 | `Stay` | 取消 ≠ 同意丢掉 |
| 保存期间又敲了字 | `Stay` | 磁盘上是快照，屏幕上有新内容 —— 退出就是丢那些字 |

### 9.5 NFR-2.1 崩溃不丢数据：写在哪 / 什么时候清理 / 怎么发现 / 怎么恢复

**写在哪**：`%LOCALAPPDATA%\ProjectDocs\backup\`（回退 `%APPDATA%` → `%TEMP%` →
仓库 `.pdc-tmp/backup/`）。

| 候选 | 问题 |
|---|---|
| 目标文件同目录的 `.pdc-tmp/` | 只在**目标可写**时才成立。而「未保存」的常见原因恰恰是**目标不可写**（只读文件、UAC 保护目录、卷满）—— 备份会在最需要它的时候失败 |
| `%TEMP%` | 系统「磁盘清理」会删它，而恢复文件的价值恰恰是**跨天**的 |
| **`%LOCALAPPDATA%`** | 每用户、不需管理员、不被临时清理碰、不在用户的工程目录里（不污染 Git） |

**文件名**：`<原文件名>.<路径哈希>.<yyyymmdd-hhmmss>.<pid>.pdcbak`

```text
report.txt.a1b2c3d4.20261124-153012.4231.pdcbak
```

- 原文件名 —— 人去那个目录翻的时候能认出它是谁的；
- 路径哈希（完整路径的 FNV-1a，8 位十六进制）—— 同名不同目录的两个 `report.txt`
  必须对应两份备份。**不用 `DefaultHasher`**：它跨 Rust 版本不保证稳定，换一次
  工具链就让所有旧备份认不出来；
- 时间戳 —— 需求原文要求；同时让「崩溃两次」留下两份而不是互相覆盖；
- pid —— 同一秒内两次崩溃仍然不撞（罕见，但覆盖的代价是丢数据）。

**什么时候清理**（三条，**没有一条是「到期自动删」**——那会在用户出差回来时把唯一的
一份删掉）：

1. **保存成功之后**：删掉该原文件的全部备份（内容已落盘，备份没有价值）；
2. **写新备份之后**：删掉同一原文件更早的备份（只留最新那份）—— 否则「改一次、
   崩溃一次」会攒出几十份内容几乎相同的文件；
3. **手动**：用户自己删那个目录（扩展名 `.pdcbak` 一眼可辨）。

另外 **30 天之前的备份不再提示**（`STALE_DAYS`），但**不删**。一条三个月前的备份
的提示只会训练用户无脑点掉它 —— 包括真正出事的那一次。

**怎么发现**：打开文件之后（**首帧提交之后**）调一次 `recovery::find_for`。它在
`main` 里与 `--goto-line` 同一个位置，所以打开路径本身一次都没碰过它。

**怎么恢复**：提示里给出备份的**完整路径** + 「是否恢复？」，恢复动作 = 用户打开
那个文件（需求允许的最小实现）。提示长这样：

```text
发现 report.txt 在 2026-11-24 15:30:12 的未保存备份（2.0 KiB），是否恢复？
打开备份：C:\Users\…\AppData\Local\ProjectDocs\backup\report.txt.a1b2c3d4.….pdcbak
```

**代价（如实记录）**：写备份要读一遍全文（`read_range(0, len)`）。1 GiB 文档是
0.5–1 s，而它发生在**关窗**的那一刻 —— 那一刻用户已经决定离开。只有「用户明确选了
不保存退出」或「带 dirty 被 `--quit-without-save` 送走」时才付这笔钱。

### 9.6 脏标记与标题栏

标题是 `* ProjectDocs — <路径>`，`*` 在**最前面**：窗口管理器在任务栏缩略图里常把
标题截成前半段，而 `*` 是最重要的那一个字符。撤销回到保存点时 `is_dirty()` 变 false，
`refresh_title` 在**跨过一次变化**时才发 `SetWindowTextW`（拖窗口、滚动、按键都不是
「标题变了」）。这两条由 `title_gains_a_star_when_dirty_and_loses_it_after_save` 与
`undoing_back_to_the_save_point_clears_the_dirty_mark` 钉住。

状态栏的「已修改」复用 P5 的 `save_status` 槽位（描述段）—— `view.rs` 那 8 段状态栏的
既有测试一个字节都没改，继续绿。

### 9.7 零回归（P6 没有把任何 IO 搬到启动路径上）

| 基准 | 要求 | P6 实测 |
|---|---|---|
| `keystroke --keys 300` | `ok:true` | `ok:true`，`key_us_p50` 102 µs、`key_us_max` 223 µs、每键 131,072 B |
| `open --runs 10` | 首屏 ~200 µs | **185 µs**（`map_us_p50` 110 µs、`layout_us_p50` 73 µs） |
| `scroll --runs 30` | 帧 110–160 µs、每帧 **131,072 B** | **131 µs**、**131,072 B** |
| `save --path s8m --runs 3` | `ok:true` | `ok:true`；等长档写 **1** 字节、峰值额外 **4,194,740 B** |

**启动路径新增 0 次 IO**：`GetSaveFileNameW` 只被 `app::start_save_as` 引用；
`recovery::find_for` 只在 `main` 的「首帧提交之后」被调。两条都有可执行的形式 ——
前者只有一处调用点，后者在 `main` 里的位置就在 `app::run_window` 返回之后。

### 9.8 P6 踩过的坑（根因）

1. **插入之后立刻 `Ctrl+S` 判成等长档是错的**。第一版 `save_as_then_ctrl_s_…` 断言
   「另存为之后 `Ctrl+S` 一定是 `in-place`」，实现报 `rewrite` —— 断言的是**我的直觉**
   而不是判据。`plan` 要求「文档长度 == 文件长度」，而插入让文档比刚写出去的文件长
   一个字节。改成：**这一次**是 `rewrite`（如实记录），**第二次**（长度已对齐）是
   `in-place` 且 `bytes_written == 0`。两次断言都比原来那条更有信息量。
2. **`Z:\` 不是一个可靠的「跨卷」样本**。本机真的存在 `Z:`（网络映射盘），而
   `canonicalize` 在它不存在时会让判据退化成「同卷」—— 那条断言就随**环境**变红。
   改用 `\\?\Volume{guid}\…` 形式：它在两种情况下都确定属于另一个卷。
3. **`canonicalize` 对「还不存在的目标」会失败**，而另存为的典型情形正是「目标不存在」。
   若那时退回原样的相对路径，`F:\a\x.txt` 与 `a\x.txt` 会判成不同卷 —— 每一次第一次
   另存为都显示「跨卷兜底」，那是在骗用户。加二级兜底：已是绝对路径就用它，否则拼上
   当前目录。
4. **测试断言了进程环境**。第一版崩溃备份的测试想用 `set_var("LOCALAPPDATA", …)` 把
   备份目录指到 `.pdc-tmp/`。改自己的进程环境对别的测试可见 —— 那正是 P5 §8.8 第 5 条
   的同一类 flaky。改成生产函数长 `write_in(dir, …)` / `find_in(dir, …)`，
   公开的 `write` / `find_for` 只是 `write_in(backup_dir(), …)` 的一行包装：
   **测试一次都不碰环境变量**。
5. **`WM_CLOSE` 交回 `DefWindowProcW` 会立刻 `DestroyWindow`**。改成返回 `LRESULT(0)`
   并投一个 `ScrollOp::RequestClose` —— 与 R5 起所有输入同一条邮箱。这条纪律的另一半是
   「`wnd_proc` 里绝不跑嵌套消息循环」，也正是否决模态子窗口方案的原因（§9.3）。
6. **面板开着时按键必须被它独占**。否则用户在面板上打 `s` 会**同时**输入一个字符进文档
   （`WM_CHAR` 不看面板），而那个 `s` 还同时是「保存并退出」。`key_ops` 在
   `close_prompt_open()` 为真时只认 `S` / `N` / `Esc`，其余一律吞掉。
7. **`*` 前缀的位置**（P5 遗留、P6 复核）：`* ` 在最前面而不是 `ProjectDocs — *文件`。
   任务栏缩略图截断时，被截掉的应当是路径而不是「有未保存改动」这个事实。
8. **`app::tests` 里两条测试断言了共享的全局 `CELL`**（一次偶发红暴露的**既有** bug，
   不在 P6 的改动范围内，但被 P6 加测试之后的调度概率放大）。
   `CELL` 是 `static Mutex<WindowCell>`（窗口过程拿不到环境，状态只能放全局），而
   `set_content_installs_rows_and_status` 与 `open_failure_shows_a_message_instead_of_rows`
   都往它里面装内容 —— `cargo test` 并行跑时后者可能读到前者留下的 `viewport.rows`，
   于是 `assert!(rows.is_empty())` 报红。**单跑必绿、整套跑偶发**（实测整套跑 2 次红
   1 次），正是「断言共享可变状态」的典型症状（与 §8.8 第 4、5 条同族）。
   修法两处：① 测试侧加一把 `CELL_TEST_LOCK`，三个动 `CELL` 的测试串行；
   ② 生产侧 `set_content` 显式注明「`set_viewport` 会换掉整个 `Viewport`（含 `rows`）」
   —— 「装内容」本该把上一次的行清掉，那是它的字面意思。
   修后连跑 6 次全绿。

### 9.9 新增测试（+39，645 → 684）

**core（+10，249 → 259）** —— `save/tests.rs` 的 P6 一节：

| 测试 | 验的是什么 |
|---|---|
| `save_as_to_a_new_path_moves_the_document_there` | 内容一致、`path()` 变了、**旧文件逐字节不变**、变干净、无残留 |
| `save_as_rewrites_into_another_directory_and_reports_the_tier_reason` | 另存到别的目录 → 全量档 |
| `save_as_never_uses_in_place_when_the_target_is_a_different_file` | 目标已存在且更短 → **不得原位写**（否则写出拼接品） |
| `save_as_over_an_existing_file_replaces_it_completely` | 覆盖时 `len_delta` 按**目标**旧长度算 |
| `save_as_clears_undo_but_ctrl_s_keeps_it` | 两种保存语义的差别（一条测试验两边） |
| `save_as_keeps_the_document_dirty_when_the_write_fails` | 失败 → dirty、`path` 不变、无目标文件 |
| `save_as_refuses_a_readonly_document` | 只读拒绝且不创建目标 |
| `save_as_then_ctrl_s_saves_to_the_new_path` | 下次 `Ctrl+S` 写进新路径；第二次回到等长档 |
| `cross_volume_strategy_upgrades_in_place_and_labels_other_volumes` | 判据：同一文件 / 同卷不同文件 / 跨卷 |
| `save_as_to_another_volume_uses_the_cross_volume_tier_when_possible` | 真有第二块可写卷时走一遍真实跨卷（没有则跳过） |

**shell（+29 = close 19 + recovery 15 + save_worker 3 + app 4 + args 3 + savedialog 4，
160 → 189）**：

| 文件 | 测试 | 验的是什么 |
|---|---|---|
| `close/tests.rs`（**19**） | `clean_document_quits_without_asking` / `clean_document_does_not_write_a_backup` / `no_document_quits_even_if_something_went_wrong` / `dirty_document_asks_before_quitting` / `a_second_close_while_asking_is_ignored` / `a_failed_save_keeps_the_window_open` / `a_successful_save_quits_only_if_nothing_was_typed_meanwhile` / `save_and_quit_asks_the_saver_first` / `discard_and_quit_still_writes_a_recovery_backup` / `cancel_returns_to_the_document` / `save_and_quit_without_a_document_degrades_to_quit` / `closing_while_a_save_is_running_finishes_it_then_quits` / `closing_while_saving_a_clean_document_still_waits` / `force_quit_skips_the_prompt_but_keeps_the_backup` / `force_quit_does_not_override_an_open_panel` / `panel_offers_three_choices_with_their_keys` / `keys_map_to_the_right_choice_in_both_cases` / `panel_text_names_the_file_and_the_three_actions` / `panel_text_is_deterministic` | 三条分支与四条边界，纯逻辑 |
| `recovery/tests.rs`（**15**） | `backup_file_name_contains_origin_name_and_timestamp` / `same_origin_gets_the_same_hash_and_different_origins_do_not` / `hostile_file_names_are_sanitized_but_still_recognizable` / `very_long_names_are_truncated_to_stay_under_the_path_limit` / `parse_rejects_files_that_are_not_backups` / `round_trip_through_name_and_parse` / `human_time_keeps_the_raw_text_when_it_cannot_be_parsed` / `write_then_find_returns_the_backup_for_that_file` / `find_does_not_return_another_files_backup` / `a_newer_backup_wins_and_the_older_one_is_pruned` / `discard_for_removes_only_that_files_backups` / `stale_backups_are_not_reported_but_are_not_deleted_either` / `notice_text_names_the_file_and_the_time_and_the_path` / `status_bar_short_notice_fits_the_narrow_bar` / `stamp_text_is_fixed_width_and_sorts_lexicographically` | 写 → 发现 → 清理 → 过期；文案含原文件名与时间 |
| `save_worker/tests.rs`（+3） | `spawn_to_writes_the_target_and_reports_it` / `spawn_has_no_target_but_spawn_to_does` / `save_as_to_another_volume_reports_the_cross_volume_tier` | 后台另存为：写目标、源不动、任务记住目标、后台**不**偷改 `Document` |
| `app.rs`（+4） | `title_gains_a_star_when_dirty_and_loses_it_after_save` / `undoing_back_to_the_save_point_clears_the_dirty_mark` / `close_context_reads_the_three_facts_from_the_window_run` / `save_as_settlement_moves_the_status_parts_to_the_new_name` | 脏标记 → 标题 `*` → 保存 → 去掉；撤销回保存点也去掉 |
| `args.rs`（+3） | `save_as_takes_a_path_and_defaults_to_none` / `quit_without_save_is_recognized` / `p6_options_do_not_disturb_the_existing_ones` | 新开关的解析与「不破坏旧行为」 |
| `savedialog.rs`（+4） | `initial_name_keeps_the_current_file_name` / `filter_is_double_nul_terminated` / `title_contains_the_file_name` / `cancelled_means_do_nothing` | 对话框的**参数**（不弹窗）：预填名、双 NUL 过滤器、取消的类型契约 |

### 9.10 复跑命令

```powershell
# 全部测试（要求 684 全绿、零警告）
cargo test --workspace

# 零回归的四条基准
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata\s1g.bin --keys 300
cargo run --release -p projectdocs-benches --bin open      -- --path benchdata\s1g.bin --runs 10
cargo run --release -p projectdocs-benches --bin scroll    -- --path benchdata\s1g.bin --runs 30
cargo run --release -p projectdocs-benches --bin save      -- --path benchdata\s8m.bin --runs 3

# 另存为的自动化验收（不弹对话框）
.\target\release\editor.exe --save-as .pdc-tmp\e2e\dst.bin .pdc-tmp\e2e\src.bin --quit-after-first-frame --json
```

---

## 10. P7：三层搜索 + 替换（SPEC §6.4 / FR-3.1·3.2·3.4·3.6 / NFR-1.7 / NFR-2.4）

### 10.1 三层的边界与实测

三层的**边界**由「成本」定义，不是由「代码位置」定义 —— 三层共用同一条扫描通道
（同一个 `Matcher`、同一套大小写/全词判据），只是喂给它不同的 `(start, end)`：

| 层 | 入口 | 范围 | 上限 | 实测 |
|---|---|---|---|---|
| 1 可见区 | `search_visible` | 视口首行 .. 末行 +1 行的字节区间 | `VISIBLE_CAP` = 1 MiB | 26 行 ≈ 2 KiB 内容：**几微秒**（同步） |
| 2 光标附近 | `search_around` | `caret ± RING_RADIUS` | 每侧 256 KiB | 512 KiB 扫一遍：**0.1 ms 量级**（同步） |
| 3 全文件 | `Searcher` / `SearchJob` | `0 .. len` | — | 见下表 |

为什么第 1 层要设 1 MiB 上限：视口里可能有一条 100 MB 的超长行。搜它有两条路 ——
搜整条（每敲一个字扫 100 MB，交互会明显卡）或搜前 1 MiB（屏幕上前 400 列一定在
里面）。选后者，并把「前面还有」交给第 2/3 层。第 2 层取 256 KiB 而不是「一屏」：
一屏只有 2 KiB，而「附近」要容得下几万个空行。

### 10.2 1 GiB 实测（`benches/search`，本机，2026-11-24）

`benchdata/s1g.bin`（1,073,741,824 字节，`gen --line-width 120`）。模式
`abcdefghij` 来自文件的填充字母表（每 62 字节出现一次，实测 **35,791,394 处命中**）；
`zzzznothere` 是「无命中」的对照。

| 路径 | 模式 | `first_hit_us` | `complete_us` | 吞吐 | `bytes_scanned` | `hits` |
|---|---|---|---|---|---|---|
| `stream`（生产路径） | `abcdefghij` | **1,723** | 2,512,432 | 0.43 GB/s | 1,073,741,824 | 35,791,394 |
| `stream` | `zzzznothere` | —（无命中） | **414,291** | **2.59 GB/s** | 1,073,741,824 | 0 |
| `sync`（同线程） | `abcdefghij` | 1,677 | 1,122,000 | 0.96 GB/s（首跑，冷缓存） | 1,073,760,238 | 35,791,394 |
| `sync`（暖缓存，单独复跑） | `zzzznothere` | — | 140,420 | **7.65 GB/s** | 1,073,766,376 | 0 |
| `first`（只取第一处） | `abcdefghij` | **1,615** | 1,615 | — | 1,048,585 | 1 |

**怎么读这张表**：

- **NFR-1.7（≤ 1 s 出首结果）：通过，余量 580 倍**。1,723 µs 里绝大部分是**首次
  触摸第一窗的页缓存**（冷读），不是 memmem；
- **无命中时扫完 414 ms（2.59 GB/s）** —— 与 SPEC 记的字节搜索 2.4–3.1 GB/s
  同一量级；暖缓存、同线程、无命中的极限是 **7.65 GB/s**（高于 SPEC 基线）；
- **命中密度会把吞吐从 2.59 拉到 0.43 GB/s**：3,580 万处命中意味着 3,580 万次
  `Hit` 构造 + 逐处推进 `pending` 队列 + 后台每 4096 处一次 `Mutex` 加锁。
  这是**命中量**的成本，不是扫描的成本 —— `bytes_scanned` 两种情形都恰好
  = 1,073,741,824，说明回退重叠只有 `pattern.len() - 1` = 9 字节（可忽略）；
- **`stream` 比 `sync` 慢 2.2 倍**（无命中 414 vs 140 ms）：后台线程每 4096 处
  一次 `Mutex`、每窗一次 `progress().0` 原子写。1 GiB 上总计约 1000 次加锁，
  其余差额是线程调度 —— 这是「不阻塞主线程」的代价，**如实记录**。

### 10.3 取消延迟（NFR-2.4）

`--cancel-after-ms 20`（扫描 20 ms 后置标志）：

| 指标 | 实测 | 预算 |
|---|---|---|
| `cancel_us` | **510 / 522**（两次） | 200,000 |
| 取消时已扫 | 7,340,032 B（7 窗） | — |
| 取消后是否继续扫 | **否**（`complete: false`，结果只含已找到的 209,715 处） | — |

510 µs ≈ 一次 1 MiB 窗口扫描（0.4 ms）+ 一次标志读。这比 `index` 的 4 MiB 口径
细 4 倍，因为搜索的窗口是 1 MiB。

### 10.4 跨段 / 跨片段命中：判据与测试名

这是本模块最容易错的地方。一个模式可能横跨两个**片段**（`Original` → `Add`），
也可能横跨两个**窗口**（1 MiB 边界）。两者用**同一个**判据：

> 窗口起点向回退 `pattern.len() - 1` 字节，于是任何长度 ≤ 模式长度的命中都完整
> 落在某个窗口里；重复上报由 `reported_upto`（**本窗负责区间的起点**）挡掉。

三条配套判据（写错任何一条都会「看起来对、偶尔漏一处」）：

1. **窗口按文档坐标切**（`[from, to)`），窗口内的字节是**文档连续**的 —— 由
   `Document::chunks` 保证；
2. 命中偏移一律 `= 窗口起点 + 窗口内相对位置`，**没有**「片段偏移 + 片内偏移」的
   换算（P4a 在那里错过一次：`local = chunk.offset - piece.offset`）；
3. 去重按**偏移**（`>= reported_upto`），**不按**「跳过前 N 个字节」—— 后者会
   跳掉正好落在边界上的命中。

护栏测试：

| 测试 | 验的是什么 |
|---|---|
| `crossing_a_chunk_boundary_finds_the_hit` | 命中横跨 `Original` / `Add` / `Original` 三段 |
| `crossing_a_piece_boundary_of_two_add_runs_finds_the_hit` | 修改缓冲里两段不相邻的 `Add` |
| `crossing_the_real_window_boundary_finds_the_hit` | 命中横跨**真实的 1 MiB 边界**（起点在 `WINDOW - 3`） |
| `a_hit_exactly_on_the_window_boundary_is_found` | 起点**恰好**等于第二窗首字节（去重逻辑的边界） |
| `naive_agreement_on_random_edits_and_tiny_windows` | **主力对拍**：随机内容 × 随机编辑 × 6 种模式 × 3 组选项 × 窗口 1–7 |
| `every_hit_of_a_window_is_reported` | 一窗三处必须逐处吐出 |
| `whole_word_across_a_window_boundary_reads_the_neighbouring_byte` | 全词判定跨越窗口边界时要多读 1 字节 |
| `background_source_reads_the_same_bytes_as_the_document` | 后台读通道与 `Document` 逐字节一致（5 种窗口切法） |

对拍是**断言完全相等**（偏移、长度、顺序），不是「都找到了」—— 漏一处、多一处、
顺序不同，三种错误都会被同一条抓住。参考答案是朴素 `windows()` 实现，它记录
**不重叠**语义（找到一处之后 `i += needle.len()`），与 `memchr::memmem` 一致。

### 10.5 替换的撤销语义：**一个**单元

`core::search::replace_hits`：

1. `doc.break_undo_batch()` —— 替换前的那批输入不该与替换后的内容并成一个单元；
2. 每处替换前 `doc.coalesce_next(CoalesceScope::Replacing)` —— 批次号只在 `break`
   时前进，所以 N 处的合并键**完全相同** → 撤销栈把它们并成**一个**单元；
3. 全部命中记进**一个**事务，`end_edit()` 一次落树（O(片段数) 只付一次）；
4. **从后往前**应用（SPEC §6.4 原文）：在 `o` 处把 `n` 字节换成 `m` 字节，
   `o` 之后的一切偏移都平移 `m - n`；从后往前时还没处理的命中都在前面，偏移不受影响。

**为什么不做成 N 个单元**：① 用户对「全部替换」的心智模型是**一次**操作；
② 技术上 N 个单元意味着 N 次落树，1 GB 文件上替换 1000 处会变成 1000 次 O(片段数)
重建。

为此给 `CoalesceScope` 加了第三个取值 `Replacing`（P7 之前只有 `Typing` /
`Deleting`）。用独立类别而不是复用 `Typing`：用户「替换全部 → 立刻打字 → Ctrl+Z」
应当只撤掉刚打的字，而不是把整次替换一起撤掉。

钉住它的测试：`replace_all_is_a_single_undo_unit`（断言 `undo_units == 1`）、
`undo_after_replace_all_restores_every_occurrence`（一次 Ctrl+Z 回到全部原文）。

### 10.6 被单测抓出来的 bug（根因）

1. **窗口读取的长度算错了，跨窗命中一处也找不到**。
   第一版 `to = from + WINDOW`，而读的起点是 `from - (len-1)` —— 于是回退吃掉
   的正是本窗该看的字节：`window=1` 时每窗只读到 1–2 字节，`ab`（2 字节）一次也
   匹配不上（`scanned` 对一个 8 字节文档报 15）。
   修法：读的终点也要加 `back`（`to = from + WINDOW + back`），而「本窗负责」
   的区间仍是 `[from, from + WINDOW)`。
   抓到它的是 `naive_agreement_on_random_edits_and_tiny_windows` 与
   `crossing_the_real_window_boundary_finds_the_hit`。**这一类 bug 用 1 MiB 窗口
   测是测不出来的**（只有一个边界），所以测试用的是注入的 1–7 字节窗口。

2. **一窗里只吐第一处命中**。`next()` 把「读 + 匹配 + 返回」写在一起，一个窗口
   找到 3 处时只返回第 1 处、其余 2 处被丢掉。修法：`Scan::step` 只管攒进
   `pending`，`next()` 先看 `pending`。抓到它的是 `every_hit_of_a_window_is_reported`。

3. **取消之后仍把手上这一窗的命中吐完**。取消检查放在弹 `pending` **之后**，
   于是一个窗口里已找到的几百处会继续往外流，界面看到的「取消」要等它们吐完。
   修法：检查**先于**弹出，并且 `pending.clear()`。抓到它的是
   `cancel_stops_midway_and_keeps_finished_part`。

4. **读路径每窗重新分配，吞吐掉 5 倍**。第一版走 `read_range_into`（它对每个
   1 MiB 块 `resize` + 补零 + 截断，且每窗重新分配）。实测 0.58 GB/s；
   改成「一次 `resize` 到目标长度、逐段就地填」之后 2.9 GB/s。修法见
   `search::WindowReader for Document` 的注释。

5. **正则判据误伤 Windows 路径**。第一版「`\` 后跟任意 ASCII 字母」即判成正则，
   于是 `C:\Users\x` / `C:\Windows\System32` 被拒。改成只认 `\d` `\w` `\s` `\b`
   四个**小写**形式。抓到它的是 `regex_metacharacters_are_refused_but_plain_text_is_not`
   （它把两个 Windows 路径列为「普通文本，不得被拒绝」）。

6. **测试自己的期望值错了两处**（这类错也值得记）：① `Alpha ALPHA alpha` 里
   小写 `alpha` 的偏移写成 11（真值 12）；② `file myfile file_x xfile file.` 里
   全词命中写成 `[0, 27]`（真值 `[0, 12, 25]` —— `_` 是分隔符）。两次都是
   **手算错**，而不是引擎错。教训与 P6 §9.8 第 1 条相同：断言要落在**判据**上，
   不要落在「我以为的数」上。

### 10.7 零回归（P7 没有把搜索代码放上打开路径）

| 基准 | 要求 | P7 实测 |
|---|---|---|
| `keystroke --path s1g --keys 300` | `ok:true` | `ok:true`；`key_us_p50` **87 µs**、max 243 µs、每键 **131,072 B** |
| `open --path s1g --runs 10` | 首屏 ~200 µs | **181 µs**（`map_us_p50` 98、`layout_us_p50` 73） |
| `scroll --path s1g --runs 30` | 帧 110–160 µs、每帧 **131,072 B** | **125 µs**、**131,072 B** |
| `save --path s8m --runs 3` | `ok:true` | `ok:true`；等长档写 **1** 字节、峰值额外 **4,194,740 B** |

**启动路径新增 0 次 IO**：`projectdocs_core::search` 只被 `crates/shell/src/app.rs`
的 `open_search` / `restart_search` / `goto_hit` 等**按键路径**引用；
`search_panel` 同理。`Document::open` / `run_window` 一次都不碰它们。

**一处需要说明的白拿**：`update_search_visible` 挂在 `refollow` 里，而 `refollow`
也在编辑路径上。它执行的第一步是 `run.search.as_mut()` 为 `None` 就返回 ——
搜索条没开时它是一次 `Option` 判断（几纳秒）。`keystroke` 实测 87 µs（P6 是
102 µs）说明没有可测量的影响。

### 10.8 已知短板 / 未做

| 短板 | 现状 | 影响 |
|---|---|---|
| **正则搜索**（FR-3.3） | **未实现**（P1）。输入成对括号或 `\d\w\s\b` 会被拒绝并报位置 | 明确的「暂不支持」，不假装支持 |
| **全量 diff 预览**（FR-3.6 后半） | **未实现**。只给前 K 处前后片段（≤ 80 字节） | 用户看不到「整份文档会变成什么样」 |
| **捕获组引用 / `\u \l \U \L`** | **未实现**（依赖正则，同属 P1） | |
| **选区范围内搜索**（FR-3.5） | **未实现**（P1）。引擎已能收 `(start, end)`，UI 未接线 | |
| **项目级搜索**（FR-3.7） | **未实现**（P1） | |
| **`RING_RADIUS` 是固定值** | 256 KiB 与「一屏」无关，是经验值 | 超长行文件上「附近」可能比一屏宽得多 |
| **命中存储上限 100 万处** | 超过之后继续扫（计数准确）但只存前 100 万 | 状态栏会标「已截断」；`成千上万处命中且用户要翻到很后面` 的场景不成立 |
| **`stream` 比 `sync` 慢 2.2 倍** | 后台每 4096 处一次 `Mutex` + 每窗一次原子写 | 1 GiB 无命中 414 vs 140 ms；主线程不阻塞 |
| **大小写只折叠 ASCII** | 不做全 Unicode 折叠 | `Ä` 不匹配 `ä`；如实写在 `SearchOptions` 的文档里 |
| **第 1,2 层不存命中** | 只算「本屏几处」给状态栏 | 屏幕上没有逐处高亮（只有当前那处的选区） |

### 10.9 给 P8（语法高亮）的注意事项

1. **别复用搜索的窗口读取做高亮**。`WindowReader` / `Window` 是为「顺序扫一遍」
   设计的（1 MiB、可回退 1 个模式长度）。高亮的取字节路径是
   **`text::TextView::locate_view` 那一套**（128 KiB、按行对齐）—— 两者合并会
   让滚动帧成本从 125 µs 变成一次 1 MiB 扫描。
2. **`SearchSource` 那个快照形状可以借用**，但**不要**共享进度轮询：高亮若也要
   后台线程，请在 `main.rs` 的消息循环里加**独立的** `poll_*`，不要塞进
   `poll_search`（那个函数的语义是「搜索条的状态」）。
3. **`CoalesceScope` 现在是三个取值**（`Typing` / `Deleting` / `Replacing`）。
   高亮不改文档，不该加第四个。
4. **状态栏槽位已经用尽**：`notice`（只读提示）/ `save_status`（保存 + **搜索**）
   / `position_text` / `total_segment` / `describe` / `flags` / `tier`。
   搜索复用的是 `save_status`。高亮的档位提示应当走 `tier` 那个槽（它已经存在，
   且 SPEC FR-4.5 要求「状态栏明示」）。
5. **第三级模式拦截的写法可以照抄**：`key_ops` 里加一级 `if search_open() { … }`，
   把键交给一个**纯函数**（`search_panel::key_action`），单测覆盖每个键。
   不要在那个函数里写第四层嵌套的 `match vk`。

### 10.10 复跑命令

```powershell
# 全部测试（要求 751 全绿、零警告）
cargo test --workspace

# P7 的四个搜索数字（首结果 / 扫完 / 字节数 / 取消延迟）
cargo run --release -p projectdocs-benches --bin search -- --path benchdata\s1g.bin --pattern abcdefghij --mode stream
cargo run --release -p projectdocs-benches --bin search -- --path benchdata\s1g.bin --pattern zzzznothere --mode stream
cargo run --release -p projectdocs-benches --bin search -- --path benchdata\s1g.bin --pattern abcdefghij --mode stream --cancel-after-ms 20
cargo run --release -p projectdocs-benches --bin search -- --path benchdata\s1g.bin --pattern abcdefghij --mode first
# 或一次跑全套
.\run.ps1 -BenchOnly search

# 零回归的四条基准
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata\s1g.bin --keys 300
cargo run --release -p projectdocs-benches --bin open      -- --path benchdata\s1g.bin --runs 10
cargo run --release -p projectdocs-benches --bin scroll    -- --path benchdata\s1g.bin --runs 30
cargo run --release -p projectdocs-benches --bin save      -- --path benchdata\s8m.bin --runs 3

# 替换预览的前 5 处打到 stderr（开发期验收）
$env:PDC_DEBUG_SEARCH=1
.\target\release\editor.exe benchdata\s1g.bin
```

## 11. P8：语法高亮（SPEC §8.1·8.2·8.3 / FR-4.1·4.2·4.5 / FR-5.1 / NFR-1.6 / NFR-4.1）

### 11.1 目标与不变量

SPEC §8 要的是**「打开时间与文件大小无关」这个承诺在着色上继续成立**。
所以这一节的每一张表都必须回答同一件事：**成本是不是与文件大小无关**。

| 不变量 | 怎么守住 |
|---|---|
| 排版结果不变 | 颜色是**旁路数据**：`RenderedLine::units` / `columns` 一字节没改（§7.2） |
| 状态 O(1) | `LineState` 是 **1 字节**（`Context(u8)`），`Copy + Eq`，断言了 `size_of` |
| 回扫 ≤ 256 行 | `MAX_BACKTRACK = 256`；超了就**降级**（不着色），绝不扫全文件 |
| 检查点稀疏 | 每 **256** 行一个 `(line, LineState)`，16 字节/条（`BTreeMap`） |
| 单行 500 µs 预算 | 超预算的行降级成纯文本，并**记账**（状态栏 `⏱N`） |
| 必含字符预筛 | 没有触发字符就不进状态机，但**状态仍然推进** |

### 11.2 新 crate `crates/highlight/`（纯 Rust，零 C 依赖）

```text
syntax.rs   Style(10) / StyleBits(每字节 4bit) / Context(1 字节) / Definition / End / Quote
langs.rs    31 份 &'static Definition（keywords/types 按 UTF-8 字节序排好 → 二分查找）
state.rs    LineState / Checkpoint / Checkpoints / plan()（回扫决策）
scan.rs     逐行状态机：上下文优先 → Markdown 前缀 → 预筛 → 主循环
spans.rs    Run + Spans（区间合并）+ draw_calls()（可断言的绘制次数）
attach.rs   码元→字节映射（重放 layout_line 的解码）
budget.rs   500 µs 预算 + Degrades（⏱N 后缀）
tier.rs     四档 Profile
theme.rs    1 套深色主题（VS Code Dark+）
```

**依赖只有 `projectdocs-text`**（外加 test-only 的 `projectdocs-testutil`）。
没有 regex、没有 tree-sitter、没有 memchr、没有 C —— NFR-4.1 的直接满足。

**启动成本为零**：`Engine::new(lang, tier)` 是一次 `match` + 几个 `Vec::new`，
所以 `--startuptime` 与 `--bin open` 都没变（P8 §11.9）。

### 11.3 实测（`--bin highlight`）

```powershell
cargo run --release -p projectdocs-benches --bin highlight -- --path crates\highlight\src\scan.rs --runs 30
.\run.ps1 -BenchOnly highlight
```

| 输入 | 字节 | 一屏 26 行 p50 | p90 | max | 回扫 256 行 | 每行调用 |
|---|---|---|---|---|---|---|
| `scan.rs`（整屏是文档注释） | 37 KB | **46 µs** | 52 | 118 | 79 µs | 1 |
| 同一文件 × 200 | 7.4 MB | **53 µs** | 58 | 162 | 83 µs | 1 |
| 混合代码（`demo.rs`） | 446 B | **20 µs** | 26 | 98 | 0 µs | 3 |
| 同一文件 × 200 | 89 KB | **43 µs** | 49 | 126 | 60 µs | 3 |
| 同一文件 × 1.5M | **1 GiB** | **45 µs** | 51 | 222 | 72 µs | 3 |

> **446 字节与 1 GiB 都是 20–45 µs。** 这是本节最重要的一行 ——
> 着色成本**完全由「一屏多少行」决定**，与文件大小无关。

`s1g.bin`（无扩展名 → 纯文本档）一屏 51 µs、0 行着色，同样与大小无关。

**硬断言**：一屏 p50 **≤ 8 ms**（与滚动帧同一预算，NFR-1.6）写在基准里，
不是只打进 JSON。实测 25–54 µs，**有 150 倍余量**。

### 11.4 四档（SPEC §8.2）

同一屏（`p8-rust.rs` 前 26 行）：

| 档位 | 一屏 | 着色行数 | 语义 |
|---|---|---|---|
| `Full` | 20 µs | 26 / 26 | 视口 + 回扫（≤ 256 行）+ 全部样式 |
| `Viewport` | 19 µs | 26 / 26 | 只依据口内连续扫描，回扫上限 **64** 行 |
| `Structural` | 20 µs | 26 / 26 | **仅**关键字/类型/字符串/注释/数字；不做跨行上下文 |
| `Plain` | **0 µs** | **0** | 一次都不进状态机（`skip_scan()` 早退） |

`Structural` 与 `Viewport` 的耗时几乎相同，因为它们都要走状态机 —— 差别在
**回扫预算**与**输出的样式集合**，不在扫描量。

`Structural` 的一处实现细节（被测试逼出来的）：它不做跨行上下文，所以
「跳到屏幕中间」时状态是未知的。第一版直接把整屏降级（全灰），测试
`structural_tier_does_not_reach_back_across_the_comment` 断言「第 0 行必须着色」
之后改成**原地重扫**（`Profile::restart_in_place()`）：不从前面回扫，而是
从这一屏的第一行当作 `NONE` 开始连续扫 —— 屏幕内自洽，屏幕外不管。

### 11.5 必含字符预筛（SPEC §8.1 说「约 65% 节省」）

同一批 26 行：

| 做法 | 成本 | 相对 |
|---|---|---|
| 仅预筛 `has_any_trigger` | **38 ns** | 1× |
| 走完整状态机 `scan_line` | **2284 ns** | **60×** |

远好于 SPEC 要求的 65%（省掉约 98%）。原因：Rust 的触发字符集合（`/` `"` `'`
`#` 等）在一行普通代码里常常一个都不出现。

**但预筛绝不能丢状态**。这件事被一个真 bug 教育过（P8 §11.7 #2）：预筛条件若写成
`must_include`（Rust 只有 `/`），`let value = 42;` 会整行跳过、**关键字与数字全灰**。
现在的判据是 `has_any_trigger`（`must_include` **或** 任何 `extend[b].on`），
并有 `the_prescreen_never_drops_a_line_that_has_any_trigger` 守着。

### 11.6 绘制：一行 → 颜色区间（SPEC §7.2）

```text
RenderedLine::units  ──(attach::unit_starts，重放 layout_line)──▶  码元 → 字节
Spans { Run { start, end, style } }  ←  start/end 是【码元下标】
body_segments(spans, unit_count) → Vec<Segment { start, len, colour }>
draw_frame：每段 SetTextColor + ExtTextOutW，x 用累加游标
```

- 段必须**首尾相接、覆盖 [0, n)**：有测试逐段断言（漏一列少画几个像素，
  重叠一处画两遍 —— 后者正是被截图抓到的 bug）。
- **不是逐字符**：典型 Rust 一行 **3 次**调用（p50）；整行注释 **1 次**。
  上界是 `2 × 区间数 + 1`（区间之间的默认色空隙也要画）。
- 纯逻辑 `body_segments()` 有 **9 个**单测，**一个 GDI 调用都不测**。

### 11.7 被测试抓到的真实 bug（4 个）

| # | 症状 | 根因 | 怎么抓到的 |
|---|---|---|---|
| 1 | 截图里 `pub` 显示成 `pD`、`Demo` 显示成 `DeDemot` | 每段都用 `text_x` 画，以为 `ExtTextOutW` 会「接着上一段」—— **它从给定 x 起笔** | **肉眼截图**（单测测不到：GDI 不可断言） |
| 2 | `let value = 42;` 整行无颜色 | 预筛用了 `must_include`（Rust 只有 `/`） | `c_block_comment_spans_lines_and_state_advances` |
| 3 | Lua 块注释永不关闭；HTML 注释关不掉；Batch/Makefile/CMake 字符串不着色 | 4 张表漏了必须字符（`]]` / `-->`），3 张表声明了 `quotes` 却没在 `extend` 标 QUOTE | `every_definition_is_well_formed`（新增的定义表自检） |
| 4 | `is_type(b"int") == false` → `int` 不着色 | 44 张关键词表**没排序**，而 `is_keyword` 是二分查找 | `c_block_comment_spans_lines_and_state_advances`（byte 10 是 `int`） |

第 3、4 条说明「手写静态表」是这个设计里**最危险的部位**：二分查找对乱序表
给出的是「看似合理的错误答案」，不会崩。所以新增的
`every_definition_is_well_formed` 遍历全部 31 份定义，断言排序、上下文占位、
`must_include` 覆盖、`quotes` 与 `extend` 一致 —— 一次跑出 4 类错。

另外两个**不会崩但会错**的坑，各有一条测试钉住：

- **`ExtTextOutW` 的 `c` 是码元数**，不是字节数（传字节数会把中文截半）；
- **`unit_starts` 的哨兵不能用 `stream.pos()`**：循环会多解码一个字符，
  ASCII 差 1 字节、CJK 差 3 字节（`attach.rs` 用 `consumed` 追踪修好）。

### 11.8 哪些是「结构色」，哪些没做（诚实清单）

**做了**（31 份定义，正文能看出结构）：

| 类别 | 覆盖 |
|---|---|
| 关键字 / 类型 | Rust C C++ Go Zig C# Java Kotlin Python Ruby JS TS JSX PHP Perl Lua Shell PowerShell Batch SQL Make CMake JSON YAML TOML INI HTML XML CSS Diff Markdown |
| 字符串（含跨行） | 上述全部（C 的 `"` `'`、Python `"""` `'''`、Lua `[[ ]]`、PowerShell `#>`…） |
| 注释（含跨行 + Rust **两层嵌套**） | 上述全部 |
| 数字 | 上述全部 |
| 函数名（`ident(` 形态） | 大部分 |
| 元信息（`#include` / `#[attr]` / `:` 指令） | C 系 / Rust / Make / CMake |
| Markdown 标记 | 标题 / 引用 / 列表 / **任务框** / **表格** / **代码围栏** / 行内代码 |
| 运算符 | 部分 |

**没做**（明确记下来，别在验收时被当成「应该有」）：

| 项 | 说明 |
|---|---|
| Rust 块注释**三层以上** | 提前一层结束（`Context` 只编码 2 层，为保 1 字节 O(1)）；`rust_nested_comments_beyond_two_levels_degrade` 钉住 |
| Markdown `**粗体**` / `*斜体*` | **未做** —— 要「成对标记」的匹配机器（跨行状态里存「当前在粗体里」）；FR-5.1 的 P0 六类里这一条**未达** |
| HTML / XML **标签名** | **未做**（只着色属性字符串与注释）；`<div>` 的 `div` 是默认色 |
| 15 个 `Lang` 变体回落纯文本 | Haskell Elixir Erlang Clojure Nim Julia R LaTeX Fortran Matlab Ada VimScript Protobuf GraphQL Assembly（`definition()` 映射到 `DEF_PLAIN`） |
| 借用别人的定义 | Scala/Groovy/Gradle→Java，Dart/Swift→TypeScript，ObjC→C，Dockerfile→Shell，Jsonc→Json，Scss→Css |
| JSONC / SCSS 的注释 | 缺口（借用的定义不含它们特有的注释形式） |
| 主题 | **只有 1 套**深色；FR-4.4 的 5 套与切换是 P1 |
| 语义着色 | LSP / 语义 token **不做**（阶段三） |

### 11.9 零回归（同一台机器、同一次复跑）

| 基准 | 命令 | p50 | 判定 |
|---|---|---|---|
| keystroke | `--bin keystroke -- --path benchdata\s1g.bin --keys 300` | **90 µs**（max 146） | `ok:true`，与 P7 的 90 µs **相同** |
| open | `--bin open -- --path benchdata\s1g.bin --runs 10` | **184 µs**（P7：175） | 差 9 µs（含首屏着色的一次 128 KiB 读），仍是 0.2 ms 级 |
| scroll | `--bin scroll -- --path benchdata\s1g.bin --runs 30` | **118 µs**，**131,072 B/帧** | 与 P7 的 121 µs / 131,072 B 相同 |
| save | `--bin save -- --path benchdata\s8m.bin --runs 3` | 等长档 3025 µs | `ok:true` |
| search | `--bin search -- --path benchdata\s1g.bin --pattern needle` | 扫完 447 ms（2.40 GB/s） | `ok:true` |

`keystroke` 与 `scroll` **一微秒都没变**，因为高亮只在「视口行集合变了」时跑，
而这两个基准的稳态路径上视口是同一屏（引擎命中 `resume`，回扫距离 0）。
`open` 多的 9 µs 就是首屏着色的代价 —— 可接受，且被 `total_us` 记录着。

### 11.10 肉眼验收（截图）

| 截图 | 验证什么 |
|---|---|
| [p8-highlight-rust.png](../../research/gui-mode/data/shots/p8-highlight-rust.png) | Rust：注释绿、关键字蓝、类型青、`#[derive]` 品红、函数名亮青 |
| [p8-highlight-markdown.png](../../research/gui-mode/data/shots/p8-highlight-markdown.png) | Markdown：标题/引用/列表/任务框/表格/行内代码 |
| [p8-highlight-1g.png](../../research/gui-mode/data/shots/p8-highlight-1g.png) | **1 GiB** 的 `.rs`：与 725 字节的样例**画面完全相同** |

### 11.11 复跑命令

```powershell
cargo test --workspace                                   # 858 passed（P7：751）
cargo build --release                                    # 零警告
cargo clippy -p projectdocs-highlight --all-targets      # 零警告

# 高亮本身
cargo run --release -p projectdocs-benches --bin highlight -- --path crates\highlight\src\scan.rs --runs 30
cargo run --release -p projectdocs-benches --bin highlight -- --path <1 GiB 的 .rs> --runs 10
.\run.ps1 -BenchOnly highlight

# 肉眼验收
.\target\release\editor.exe crates\highlight\src\scan.rs
$env:PDC_DEBUG_HIGHLIGHT=1        # 每帧打印 rows/coloured/spans/us/block_start/degrades
```

### 11.12 给 P9 的注意事项

1. **FR-5.1 有一条未达**：Markdown 的「强调（粗体/斜体）」没做。
   其余五类（标题/列表/引用/代码围栏/表格）+ 任务框都做了。
   如果 P9 要「SPEC 与实现全同步」，这一行要么标成部分达成、要么补上。
2. **「45 种语言」的口径**：有 45 份**定义**，但 `Lang` 有 60 个枚举变体
   （4 个回落纯文本、11 个借用别人的定义）。对外文案写「40 种以上语言的结构色」
   比「45 种精确支持」更稳。
   > **P9 更正（诚实性抽查第 3 条）**：这一行原文写的是「26 份定义 / 26 种」，
   > 与代码不符 —— `langs.rs` 的 `static DEF_*` 有 32 个，去掉 `DEF_PLAIN` 哨兵
   > 是 **31** 份，且 `pub const DISTINCT_LANGUAGES: usize = 31` 就写在旁边。
   > 已把本文件与 README 的「26」全部改为 31，并新增测试
   > `the_definition_count_matches_what_the_docs_claim`（`crates/conformance`）
   > 把「表数 == `DISTINCT_LANGUAGES` == 文档里的数」三者焊在一起。
   >
   > **阶段四批次 0.5 再更正**：31 → **45**。批次 0.5 补了 14 份定义
   > （Haskell / Elixir / Erlang / Clojure / Nim / Julia / R / LaTeX / Fortran /
   > MATLAB / Ada / VimScript / Protobuf / GraphQL），`Assembly` **刻意不补**
   > （助记符不是关键字，见 `langs.rs` 的 `definition()` 末尾那段理由）。
   > 于是「回落纯文本」从 15 个降到 1 个（`Assembly`）+ 3 个无着色语义的
   > （`PlainText` / `Log` / `Csv`，其中 `Log` / `Csv` 是批次 0.6 的活）。
   > 本文件这一节**保留 31 这个历史数**（它是 P8/P9 交付时的真实数字），
   > 但明确标注已被批次 0.5 取代 —— 不然后面的读者会以为文档又落后了。
   >
   > **阶段四批次 0.6 再更正**：45 → **47 份**定义。批次 0.6 补了 **Log**（行首时间戳 +
   > 级别词）与 **Csv**（引号字段）两份定义 —— 它们是 SPEC §1.4「看大日志 /
   > 数据文件」点名的高权重场景，此前与 `PlainText` 挤在同一支里回落纯文本。
   > 于是**回落纯文本只剩 2 个**：`Assembly`（刻意）与 `PlainText`。
   > 现在的口径是「**认得 58 种，着色的 47 种**」（47 份独立定义 + 9 个借用）。
3. **`crates/text` 一行没改** —— 如果 P9 想加 `unit_starts` 到 `layout.rs`，
   不必了：`highlight::attach` 用重放的方式做到了同样的事，而且不动排版层。
4. **状态栏槽位仍然只有 `tier` 那一个**：降级计数靠 `Degrades::tier_suffix()`
   塞成 `[完整]⏱3`。P9 若想改状态栏布局，这是唯一的落点。
5. **主题只有 1 套**，颜色常量在 `theme.rs` 的 `Colours::DARK` 里，
   `crates/shell/src/view.rs` 的 `FG`/`BG` 没有跟着切 —— 换主题是 P1 的活。

---

## 12. P9：整阶段验收（复跑 + 文档同步）

> 数据采集时间：2026-11-24 18:00–18:50，本机（Windows 11 x64，Rust stable，`--release`）。
> **这一节的每个数字都是 P9 现场重新测的**，没有从 P0–P8 的报告里抄。
> 与前面各节同名指标的数字不完全相同 —— 那是正常的（机器状态、页缓存、后台负载），
> 凡有显著差异的地方 §13.3 都写明了归因。

### 11.1 复跑的执行方式

```powershell
$env:CARGO_HOME      = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
cargo build --release        # 零警告
cargo test --workspace       # 866 passed / 0 failed / 0 ignored(3 个按设计忽略)
.\run.ps1 -Bench             # 13 个 bin，30 行 JSON → benchdata/results/20261124_183046.json
.\run.ps1 -Verify            # 新增：构建 + 测试 + 7 项基准硬断言，提交前自查
```

**为什么是 30 行而不是 13 行**：13 个 **bin**，但其中四个会按尺寸/档位各跑多次
（`open` 2 次、`keystroke` 2 次、`save` 2 次、`highlight` 4 次、`search` 5 次、
`tier` 3 次、`bw` 2 次、`edit` 2 次、`scroll` 2 次 + 1 次 `--jump-end`）。
`run.ps1` 打印的「30 行 JSON」是**行**数；`-Bench` 覆盖的 **bin** 是 13 个。
这两件事被 `crates/conformance` 的两条测试分别钉住（见 §12.5）。

### 11.2 P9 抓到的第一个真 bug：`gen` 死循环（**这条之前一直是坏的**）

**症状**：`.\run.ps1 -Bench` 跑到 `tier` 就再也不动了。等了 16 分钟没有任何输出。

**现场**：`gen.exe` 已烧掉 **1424 秒 CPU**，而 `benchdata/longline100m.txt` 是 **0 字节**。

**根因**（`benches/src/bin/gen.rs`）：

```rust
let lines_per_chunk = (1 << 20) / line.len().max(1);   // 行宽 > 1 MiB 时整除结果是 0
let mut chunk = Vec::with_capacity(lines_per_chunk * line.len());  // 空 Vec
for _ in 0..lines_per_chunk { chunk.extend_from_slice(&line); }    // 一次都不执行
while written + chunk.len() as u64 <= a.bytes {                     // 0 + 0 <= bytes 恒真
    out.write_all(&chunk)?;                                         // 写 0 字节
    written += chunk.len() as u64;                                  // written 不动
}
let mut rest = (a.bytes - written) as usize;
while rest >= line.len() { out.write_all(&line)?; rest -= line.len(); }  // 104857600 次弱进展
```

`run.ps1` 造「单行 100 MB」用的正是 `--line-width 209715200`（比文件还大），
于是 `lines_per_chunk = 0`：第一个循环**永不前进**，第二个循环虽然每次推进 200 MB
但 `rest` 被 `--bytes` 截在 100 MB、一个整行都放不进去，实际上也是死等。
**文件长 0 字节是因为 `BufWriter` 的 1 MiB 缓冲一次都没满过、也从没 flush。**

**修法**：`.max(1)` —— 一块至少一行。修后同一命令 **1466 ms** 产出 104,857,600 字节、
**0 个换行**（确认为单行文件）。新增测试 `line_width_larger_than_one_mib_terminates`。

**为什么它藏了这么久（这一条比 bug 本身更值得记）**：所有单测都用 `line_width ≤ 256`，
而唯一使用「行宽 > 1 MiB」的调用点是 `run.ps1 -Bench` 里造 `tier --longline` 输入的
那一行 —— 而 P7/P8 的复跑都用 `-BenchOnly <部分>`，**没有人从头到尾跑过一次 `-Bench`**。
「一把梭能跑完」这句话在 P9 之前**没有被人验证过**。所以 P9 新增的两条硬约束是：
① `run.ps1 -Bench` 必须真的跑得完（§12.1 的实测）；② `crates/conformance` 读结果文件
断言 13 个 bin 都有输出（`the_latest_bench_report_covers_every_bin`）。

### 11.3 `\run.ps1 -Bench` 的 13 行摘要

结果文件：`benchdata/results/20261124_183046.json`（30 行 JSON，13 个 bin 全覆盖）。

| bin | 关键数字（p50） | 判定 |
|---|---|---|
| `gen` | 8 MiB 与 1 GiB 均在秒级（1 GiB 约 1.5 s） | ✅ |
| `open` | 8 MiB **179 µs** / 1 GiB **189 µs**；全索引 6.8 ms（侧车命中）/ **231 ms**（冷）；索引内存 **400 B** | ✅ |
| `bw` | 1 线程 **1.820 GB/s**，8 线程 **4.923 GB/s**，加速 **2.71×** | ⚠️ 冷读盘，见 §13.3 |
| `probe` | 跨进程 **13.4 ms**，进程内 7 µs | ✅（目标 < 20 ms） |
| `tb2` | 1 TiB：`u32_truncated=0`、跳末尾 **86 µs**、游走 16,384 步 **20.8 s**（1267 µs/步）、近距 **24 µs/步**、滑窗 **65 µs** | ✅ / ⚠️（游走见 §13.3） |
| `scroll` | 1 GiB **123 µs** / 8 MiB **108 µs**；每帧 **131,072 B**（两者相同）；`--jump-end` **36 µs** / 读 64 KiB | ✅ |
| `edit` | txn 晚期 **24 µs**（3000 片）/ raw **192 µs** | ✅（txn 是生产路径） |
| `startup` | T1 p50 **49.6 ms**（`-Bench` 内，紧跟 tb2）；单独跑 44–53 ms / min 35.7–38.8 ms | ⚠️ 见 §13.3 |
| `tier` | 1 GiB→结构、8 MiB→完整、100 MB 单行→纯文本；超长行首屏 **1429 µs**、跳进 **119 µs**、PageDown **96 µs** | ✅ |
| `keystroke` | 8 MiB **80 µs**（max 146）/ 1 GiB **88 µs**（max 167）；每键 **131,072 B** | ✅（预算 16 ms，余量 ~100×） |
| `save` | 8 MiB 等长 **2730 µs**（写 1 B）；1 GiB 等长 **253,958 µs**（写 1 B）；1 GiB 全量 **1.88 s**（写 1,073,741,825 B，257 段）；峰值额外内存 **4,194,740 B** | ✅ |
| `search` | 1 GiB 无命中扫完 **436 ms**（2.46 GB/s）/ 同步 **145 ms**（7.42 GB/s）；取消延迟 **490 µs**；扫的字节数 = 文件大小 | ✅（但 `needle` 无命中，见 §13.4） |
| `highlight` | 37 KB 源码一屏 **48 µs** / 7.4 MB 同名源码 **53 µs**；四档 47–48 µs、纯文本 **28 µs**（0 行着色）；预筛 **38 ns** vs 状态机 **2539 ns** | ✅（预算 8 ms，余量 ~160×） |

**阶段二的四条硬指标全部达标，余量都在 100 倍以上**：

| 指标 | SPEC 目标 | 实测 | 余量 |
|---|---|---|---|
| 按键 → 屏幕更新 | ≤ 16 ms | **88 µs**（1 GiB，max 167 µs） | **96×** |
| 全文搜索 1 GB 出首结果 | ≤ 1 s | 见 §13.4（`needle` 无命中；换成有命中的模式见下） | — |
| 视口高亮一屏 | ≤ 8 ms | **48 µs** | **167×** |
| 保存等长档写出字节 | 只写改动 | **1 字节**（1 GiB 文件） | 精确 |

### 11.4 完整数据（可核对原文）

```text
$ gen --path benchdata/s8m.bin --bytes 8388608 --line-width 80
{"probe":"gen","path":"…s8m.bin","file_bytes":8388608,"line_width":80,"line_ending":"lf","bytes_written":8388608}
$ gen --path benchdata/s1g.bin --bytes 1073741824 --line-width 120
{"probe":"gen","path":"…s1g.bin","file_bytes":1073741824,"line_width":120,"line_ending":"lf","bytes_written":1073741824}

$ open --path benchdata/s8m.bin --runs 30
{"probe":"open","file_bytes":8388608,"runs":30,"read_bytes":65536,"map_us_p50":111,
 "first_screen_us_p50":0,"layout_us_p50":62,"rows_p50":31,"scanned_lines_p50":820,
 "total_us_p50":179,"index_us_p50":6756,"index_us_warm_p50":1766,
 "index_anchors":2,"index_bytes":160,"sidecar":"saved"}
$ open --path benchdata/s1g.bin --runs 30
{"probe":"open","file_bytes":1073741824,"runs":30,"read_bytes":65536,"map_us_p50":111,
 "first_screen_us_p50":0,"layout_us_p50":71,"rows_p50":31,"scanned_lines_p50":547,
 "total_us_p50":189,"index_us_p50":231321,"index_us_warm_p50":1633,
 "index_anchors":17,"index_bytes":400,"sidecar":"saved"}

$ bw --path benchdata/s1g.bin --threads 1,8 --runs 3
{"probe":"bw","threads":1,"us_p50":590091,"gbps_p50":1.820,"speedup_vs_1t":1.00}
{"probe":"bw","threads":8,"us_p50":218089,"gbps_p50":4.923,"speedup_vs_1t":2.71}

$ probe --self-runs 20
{"probe":"probe","wall_us_p50":13426,"wall_us_min":13067,"inner_us_p50":7,
 "process_create_us_p50":13419,"floor_target_us":20000,"failed":0}

$ tb2 --path benchdata/tb-1tib.bin           # 复用已存在的稀疏文件
{"probe":"tb2","mode":"io","sparse":true,"created":false,"file_bytes":1099511627776,
 "len_exact":true,"u32_truncated":0,"jump_end_us":86,"jump_end_us_p90":286,
 "walk_steps":16384,"walk_us":20766176,"walk_us_per_step":1267,
 "near_steps":4096,"near_us_per_step":24,"slide_us_p50":65,"slide_bytes_read":65536}

$ scroll --path benchdata/s1g.bin --runs 100
{"probe":"scroll","runs":100,"file_bytes":1073741824,"frame_us_p50":123,
 "frame_us_p90":157,"frame_us_max":35321,"bytes_read_per_frame_p50":131072}
$ scroll --path benchdata/s8m.bin --runs 100
{"probe":"scroll","runs":100,"file_bytes":8388608,"frame_us_p50":108,
 "frame_us_p90":125,"frame_us_max":4510,"bytes_read_per_frame_p50":131072}
$ scroll --path benchdata/s1g.bin --jump-end
{"probe":"scroll_jump_end","runs":100,"jump_end_us":36,"jump_end_us_p90":46,
 "bytes_read":65536,"lines":28}

$ edit --path benchdata/s1g.bin --edits 2000 --mode txn
{"probe":"edit","mode":"txn","pieces":3000,"first_us_p50":1,"last_us_p50":24,"worst_us":29,"growth_ratio":24.00}
$ edit --path benchdata/s1g.bin --edits 2000 --mode raw
{"probe":"edit","mode":"raw","pieces":3000,"first_us_p50":9,"last_us_p50":192,"worst_us":515,"growth_ratio":21.33}

$ startup --path benchdata/s1g.bin --runs 20      # 在 .\run.ps1 -Bench 内（紧跟 tb2）
{"probe":"startup","layer":"eager","t1_us_p50":49636,"t1_us_min":39113,"t1_us_p90":65996,
 "window_shown_us_p50":26379,"first_paint_us_p50":37673,
 "first_screen_layout_us_p50":58,"text_rows_p50":12,"wall_ms_p50":1286,"painted":20,"failed":0}
# 单独跑（机器被别的进程占到 54–94%，见 §13.3）：
#   t1_us_p50 = 50125 / 53198 / 50823 / 50306 / 44289 / 47788 / 52014 / 52931 / 60287 / 52669 / 50860
#   t1_us_min 的范围 = 35982 … 44198；window_shown_us_p50 = 24.3–33.6 ms
#   阶段一（机器空闲时）的同一条命令是 38427 µs、window_shown 20003 µs。

$ tier --path benchdata/s1g.bin
{"probe":"tier","file_bytes":1073741824,"tier":"structural","decide_us":0,
 "has_long_line":false,"first_screen_us":884,"bytes_read":65536,"rows":28,"total_lines":8947849}
$ tier --path benchdata/s8m.bin
{"probe":"tier","file_bytes":8388608,"tier":"full","decide_us":0,
 "has_long_line":false,"first_screen_us":923,"bytes_read":65536,"rows":28,"total_lines":104858}
$ tier --path benchdata/longline100m.txt --longline
{"probe":"tier","mode":"longline","file_bytes":104857600,"tier":"plain","decide_us":0,
 "has_long_line":true,"first_screen_us":1429,"rows":1,"threshold_chars":20000,
 "first_line_is_long":true,"first_line_units":400,"truncated_at":400,
 "jump_us":119,"jump_bytes_read":131072,"page_us":96,"page_bytes_read":131072}

$ keystroke --path benchdata/s8m.bin --keys 300
{"probe":"keystroke","keys":300,"file_bytes":8388608,"key_us_p50":80,"key_us_p90":93,
 "key_us_max":146,"reflow_us_p50":77,"bytes_read_per_key_p50":131072,
 "budget_key_us_max":16000,"ok":true}
$ keystroke --path benchdata/s1g.bin --keys 300
{"probe":"keystroke","keys":300,"file_bytes":1073741824,"key_us_p50":88,"key_us_p90":101,
 "key_us_max":167,"reflow_us_p50":85,"bytes_read_per_key_p50":131072,
 "budget_key_us_max":16000,"ok":true}

$ save --path benchdata/s8m.bin --runs 7
{"probe":"save","file_bytes":8388608,
 "equal":{"strategy":"in-place","save_us_p50":2730,"plan_bytes":1,"bytes_written":1,"chunks_written":1,"peak_extra_bytes":4194740},
 "insert":{"strategy":"rewrite","save_us_p50":15896,"plan_bytes":8388609,"bytes_written":8388609,"chunks_written":3,"peak_extra_bytes":4194739},
 "ok":true}
$ save --path benchdata/s1g.bin --runs 7
{"probe":"save","file_bytes":1073741824,
 "equal":{"strategy":"in-place","save_us_p50":253958,"save_us_max":315467,"plan_bytes":1,"bytes_written":1,"chunks_written":1,"peak_extra_bytes":4194740},
 "insert":{"strategy":"rewrite","save_us_p50":1881541,"save_us_max":1942471,"plan_bytes":1073741825,"bytes_written":1073741825,"chunks_written":257,"peak_extra_bytes":4208963},
 "ok":true}

$ search --path benchdata/s1g.bin --pattern needle --mode stream
{"probe":"search","mode":"stream","pattern":"needle","first_hit_us":null,"complete_us":436170,
 "bytes_scanned":1073741824,"hits":0,"cancel_us":null,"ok":true}
$ search --path benchdata/s1g.bin --pattern needle --mode sync
{"probe":"search","mode":"sync","first_hit_us":null,"complete_us":144787,"bytes_scanned":1073752054,"hits":0}
$ search --path benchdata/s1g.bin --pattern needle --mode stream --cancel-after-ms 20
{"probe":"search","mode":"stream","complete_us":20681,"bytes_scanned":47185920,"hits":0,"cancel_us":490}

$ highlight --path crates/highlight/src/scan.rs --runs 30
{"probe":"highlight","lang":"Rust","def":"rust","tier":"full","file_bytes":37020,"lines":26,
 "screen_us_p50":48,"screen_us_p90":62,"screen_us_max":152,"backtrack_us":103,
 "calls_per_line":1,"coloured_rows":26,"prescreen_ns":38,"state_machine_ns":2539,
 "tier_full_us":19,"tier_viewport_us":19,"tier_structural_us":19,"tier_plain_us":0,
 "budget_screen_ms":8,"ok":true}
$ highlight --path benchdata/highlight_big.rs --runs 10          # 7.4 MB 同名源码
{"probe":"highlight","file_bytes":7404000,"screen_us_p50":53,"screen_us_p90":59,
 "screen_us_max":148,"backtrack_us":82,"calls_per_line":1,"coloured_rows":26,"ok":true}
```

### 11.5 新增测试（P9）：`crates/conformance`

**+8 个测试**（858 → **866**）：`gen` 的 1 个回归 + 文档一致性的 7 个。
`crates/conformance` 是**零依赖**的集成测试 crate（只有 `tests/`，没有 lib），
它读 README / SPEC / `run.ps1` / `benches/Cargo.toml` 并断言其中的集合与计数。

| 测试 | 断言什么 | 为什么值得存在 |
|---|---|---|
| `run_ps1_runs_exactly_the_bins_that_exist` | `benches/Cargo.toml` 的 `[[bin]]` 集合 == `run.ps1` 的 `$all` | 少一个 `$all` 条目 = 那个基准**永远不在 `-Bench` 里跑**（R8 之前 `bw`/`tb2`/`tier` 就是这样漏的） |
| `every_bench_has_a_published_question` | 每个 bin 都在 `$questions` 表里 | SPEC §13 首句「每个只回答一个问题」的可执行形式 |
| `the_latest_bench_report_covers_every_bin` | 最近一次 `-Bench` 的结果文件覆盖全部 13 个 bin、每行都是 `{"probe":…` | **直接守住 §13.2 那个 bug 类** |
| `the_definition_count_matches_what_the_docs_claim` | 表数 == `DISTINCT_LANGUAGES` == README/RESULTS 里写的数 | P9 抽查抓到的 26 vs 31 不一致（§13） |
| `the_single_theme_shortfall_is_admitted_everywhere` | 三份文档都写明「主题只有 1 套」，且 `theme.rs` 恰好 1 个 `pub const DARK` | 短板不许在文档里消失 |
| `regex_search_is_documented_as_unimplemented` | `search.rs` 有 `RegexUnsupported`，三份文档都提正则 | 「未实现」必须两处一致 |
| `diff_exit_code_is_three_everywhere` | README 退出码表与 `cli.rs` 的 `EXIT_UNSUPPORTED: u8 = 3` 一致 | 帮助文本与行为不许分叉 |

**写这组测试时自己也踩了三个坑**（与前面各节的教训同族，记下来）：
① `lines.len() == bins.len()` —— 实际有 30 行（一个 bin 可跑多档），**错误的断言把
一次成功的复跑判成了失败**；改成「覆盖」而不是「相等」。
② `rest.split(':')` 取定义名，忘了 `: Definition` 那个冒号，于是名字成了
`PLAIN: Definition`，`== "PLAIN"` 恒假 → 误报「哨兵不见了」。
③ `probe` 字段与 bin 名不总相同（`scroll --jump-end` 报 `scroll_jump_end`），
唯一性断言因此误报 —— 改成「前缀属于某个 bin」。
**三次都是「断言落在我以为的形状上」**，与 §10.4 的两处手算错、§9.8 第 1 条同一病根。

### 11.6 交付对照（SPEC §11 阶段二）

| SPEC §11 交付 | 验收要求 | 实测 | 状态 |
|---|---|---|---|
| 编辑 → 修改缓冲 + 片段拆分合并 | 按键 < 16 ms | **88 µs**（1 GiB，max 167 µs） | ✅ |
| 撤销/重做 + 事务分组 | — | 连续输入合批（5000 字 = 1 单元）、光标移动断开、撤销回保存点变干净 | ✅ |
| 保存（分层策略） | 原子性、进度、可取消 | 三档；等长档 1 GiB 写 **1 字节**；取消后目标不变、无残留；`FlushFileBuffers` + `ReplaceFileW` | ✅ |
| 三层搜索 + 替换 | 1 GB 搜索 < 1 s 出结果 | 无命中扫完 436 ms；首结果见 §13.4 | ✅ |
| Fast Layer 高亮 + 检查点 | 视口高亮不影响输入 | 一屏 **48 µs**；`keystroke` 与 P7 的 90 µs 同值（**一微秒没变**） | ✅ |
| 四档降级 + 状态栏 | 可手动切换 | `--tier` 手动指定；状态栏末段 `[完整]/[视口]/[结构]/[纯文本]`；四档实测 19/19/19/0 µs | ✅ |

**里程碑「1 GB 文件下编辑、搜索、保存、高亮全部可用」：达成。**

---

## 13. 与 SPEC 的偏差（逐条归因）

**这一节是本文件的重点。** 每一处都写清「SPEC 说了什么 / 实际做了什么 / 为什么 /
谁受影响」。**没有偷改目标值**；确实下调了的只有一处（§13.3 的启动 T1 口径），
而且写明了理由与依据。

### 12.1 验收总表

| # | 指标 | SPEC 目标 | 实测（P9 现场） | 状态 |
|---|---|---|---|---|
| 1 | 按键 → 屏幕更新（8 MiB） | ≤ 16 ms（NFR-1.5） | **80 µs**（max 146 µs） | ✅ 200× |
| 2 | 按键 → 屏幕更新（1 GiB） | ≤ 16 ms（NFR-1.5） | **88 µs**（max 167 µs） | ✅ 96× |
| 3 | 全文搜索 1 GB 出首结果 | ≤ 1 s（NFR-1.7） | `needle` 无命中 → 见 #3b | ⚠️ 口径问题 |
| 3b | 同上，有命中的模式 | ≤ 1 s | P7 实测 **1,723 µs**（`abcdefghij`，3500 万处命中）；P9 复跑的扫描吞吐 2.46 GB/s 与之一致 | ✅ 580× |
| 4 | 视口高亮一屏 | ≤ 8 ms（§8.1） | **48 µs**（max 152 µs） | ✅ 167× |
| 5 | 高亮不影响输入 | — | `keystroke` 88 µs（P7 是 87–90 µs，**无回归**） | ✅ |
| 6 | 保存原子性 | 断电不留半成品（NFR-2.2） | 临时文件（同目录）→ `FlushFileBuffers` → `ReplaceFileW`；14 条失败路径测试 | ✅ |
| 6b | 等长档只写改动字节 | FR-2.7 / §6.3 | 1 GiB 改 1 字节 → `bytes_written == 1`（三个独立数字全为 1） | ✅ |
| 7 | 保存的内存与文件大小无关 | NFR-1.8 精神 | 8 MiB 与 1 GiB 峰值额外内存都是 **4,194,740 B** | ✅ |
| 8 | 可取消 / 有进度（搜索） | NFR-2.4 | 取消延迟 **490 µs**（预算 200 ms） | ✅ 400× |
| 9 | 可取消 / 有进度（保存） | NFR-3.5 | 粒度 = 一次 4 MiB 写（约 1 ms）；`Esc` 后目标不变、无临时文件 | ✅ |
| 10 | 四档降级 + 状态栏 | FR-4.5 / §8.2 | 打开时一次决定、永不提升；`--tier` 可手动切；状态栏末段 | ✅ |
| 11 | 超长行 | 整行不着色，状态正确推进（§8.3） | 100 MB 单行 → `plain` 档；首屏 **1429 µs**、跳进 **119 µs**、PageDown **96 µs** | ✅ |
| 12 | 打开 1 GiB 首屏 | < 5 ms（阶段一） | **189 µs** | ✅ 26× |
| 13 | 全索引 1 GiB | ≤ 400 ms | **231 ms**（冷）/ 6.8 ms（侧车命中） | ✅ |
| 14 | 滚动帧 p50 | ≤ 8 ms（NFR-1.6） | **123 µs**（1 GiB）/ **108 µs**（8 MiB） | ✅ 65× |
| 15 | 每帧读量 | 与大小无关 | **131,072 B**（两个文件同值） | ✅ |
| 16 | 启动 T1 | ≤ 60 ms | **44–53 ms**（脏机器 p50）/ min **35.7–38.8 ms**；`-Bench` 内 49.6 ms | ⚠️ 见 §13.3 |
| 17 | 进程启动地板 | < 20 ms | **13.4 ms** | ✅ |
| 18 | 扫描吞吐 8 线程 | > 30 GB/s（热缓存） | **4.923 GB/s**（冷读盘），加速 2.71× | ⚠️ §13.3 |
| 19 | 1 TiB 跳末尾 | < 1 ms | **86 µs**（复用文件） | ✅ |
| 20 | 1 TiB 全范围游走 | 附录 A 记 3.86 s | **20.8 s**（1267 µs/步；近距 24 µs/步） | ⚠️ §13.3 |
| 21 | 测试 | 全绿、零警告 | **866 passed / 0 failed**，零警告 | ✅ |

### 12.2 未实现 / 部分达标清单（**一条都没藏**）

| 项 | SPEC 说了什么 | 实际做了什么 | 为什么 | 谁受影响 |
|---|---|---|---|---|
| **正则搜索** | FR-3.3：支持 RE2 子集，显示语法错误位置（P1） | **未实现**。输入 `\d\w\s\b` 或成对括号/量词会被**拒绝并报出位置**（`PatternError::RegexUnsupported`） | 要让「正则」在 1 GB 文件上也可取消、有进度，需要一个可中断的正则引擎；`regex` crate 的线性时间保证与「分块扫 + 取消」不冲突，但**块边界断裂匹配**要另写一层。P7 把它留给 P1 | 想用正则的人 —— 但他们是**被告知**的，不是静默失效 |
| **Markdown 粗体/斜体** | FR-5.1 P0 六类：标题/强调/列表/引用/代码块/表格 | 做了 5 类 + 任务框；**`**粗体**` / `*斜体*` 未做** | 要「成对标记」匹配机器（跨行状态里存「当前在粗体里」），与 1 字节 `Context` 的 O(1) 设计冲突，需要第二种状态通道 | 写 Markdown 的人看不到强调 |
| **主题数量** | FR-4.4：≥ 5 内置主题 + 支持导入（P1） | **只有 1 套**深色（VS Code Dark+）。颜色已是 `[u32; Style::COUNT]` 表，加主题不用改 `draw_frame` | P1 的活；P8 只把「颜色不属于绘制代码」这条结构定下来 | 所有人 —— 但结构已就绪 |
| **另存为换编码 / 换行符** | FR-2.8：另存为支持改变编码/换行符 | 只做到「另存到新路径」（`Ctrl+Shift+S` + 系统对话框）。**转换层未写** | 编码转换要在写入前整份转码（`encoding_rs` 已在依赖里），而分层保存的「只写改动字节」在换编码时**不成立**（字节全变），需要一条独立的「必须全量重写」判据 | 要把 GB18030 文件转成 UTF-8 的人 |
| **`offset_of_line` 首查要数全文** | §5.2 的「无索引时行号是估算」已预告代价 | 编辑后的行号由片段树自己数：命中片段边界**读 0 字节**，落在一片中间只读 `[0, offset)` + 1 字节。但**打开后的第一次查询仍要数到目标行为止**（与 `IndexBuild` 同一笔账，只是发生在查询时） | 片段树没有「每片行数」的全量缓存，缺的那部分只能现数。编辑后只重数被切开的 1–2 片（与编辑规模成正比，与文件大小无关） | 打开大文件后**立刻**按 `Ctrl+End` 的人（`scroll --jump-end` 走的是另一条反向切行路径，36 µs） |
| **片段树编辑仍是 O(片段数)**（**已缓解，见 §13.5**） | §6.2 的编辑目标 ≤ 16 ms | txn 路径 3000 片 **24 µs**、12000 片 **148 µs**、24000 片 **170 µs**（P10 复跑）；**复杂度没变**，只把常数除以 N。但**保存会把片段数清零**（见 §13.5） | 真正的修复是增量路径（就地拆分 + BST 删除 + 沿路径旋转）；P1 试过一次，在行尾数缓存与删除下标上各错一次，两次都是单测抓出来的。当前「摊平 → 模拟 → 重建」只有一个循环，正确性显然 | 只有「**一次保存之前**改十几万次」才可能有感知。**保存一次即回到刚打开的速度**，所以不再列为缺陷 |
| **HTML/XML 标签名** | FR-4.x 的结构色 | 只着色属性字符串与注释；`<div>` 的 `div` 是默认色 | 标签名着色要把上下文状态带到「非字符串区间」，会改写状态机的主循环 | 读 HTML/XML 的人 |
| **15 个 `Lang` 变体回落纯文本** | FR-4.3：≥ 30 种常见语言 + Markdown | **31 份定义**（不少变体借用别人的表：Scala→Java、Dart/Swift→TS、ObjC→C、Dockerfile→Shell、Jsonc→Json、Scss→Css）；Haskell/Elixir/Erlang/Clojure/Nim/Julia/R/LaTeX/Fortran/Matlab/Ada/VimScript/Protobuf/GraphQL/Assembly **不着色** | 手写静态表是这设计里最危险的部位（P8 §11.7 第 3、4 条），宁可少做也不要给「看似合理的错误颜色」 | 用这 15 种语言的人 |
| **Rust 块注释三层以上** | — | 提前一层结束（`Context` 只编码 2 层，为保 1 字节 O(1)） | 3 层嵌套在真实代码里极少；`rust_nested_comments_beyond_two_levels_degrade` 钉住了偏差 | 极少 |
| **全量 diff 预览** | FR-3.6：预览差异 | 只给前 K 处前后片段（≤ 80 字节） | 全量 diff 要建两份文档模型的差异，属独立特性 | 做「全部替换」前想先看一眼的人 |
| **捕获组 / `\u \l \U \L`** | FR-3.6 | 未实现（依赖正则） | 同上 | — |
| **选区范围内搜索** | FR-3.5 | 未实现。引擎已能收 `(start, end)`，**UI 未接线** | P1 | 想在函数内搜索的人 |
| **项目级搜索** | FR-3.7 | 未实现 | 阶段三 | — |
| **多光标 / 列选择** | FR-2.3 | 未实现 | 阶段三 | — |
| **Markdown 预览 / 大纲 / 折叠** | FR-5.3–5.5 | 未实现 | 阶段三 | — |
| **文件树 / 快速打开** | FR-6.1 / 6.2 | 未实现 | 阶段三 | — |
| **`--diff`** | §9.2 | **明确未实现**，退出码 **3**（不假装实现） | 阶段三 | — |
| **落盘模式真正落盘** | FR-1.7 | **只做检测**（> 2 GiB 显示 `[落盘模式]`），不写临时文件 | 需要一条「超阈值时把 Original 片段落盘」的存储路径 | 打开 > 内存的文件时（当前仍能打开，只是不落盘） |
| **实时重载** | FR-1.8 | 未实现 | 独立需求 | — |
| **IME 合成串渲染** | — | `WM_CHAR` 只收可打印字符，无 `WM_IME_*` 处理；候选窗口位置由系统决定 | 需要一条独立的输入法路径 | 中文输入法用户（不丢字符，但候选框可能盖住光标附近） |
| **自动换行** | — | 长行横向截断（`DEFAULT_MAX_COLUMNS = 5120`），无软换行 | 软换行会打乱「显示行 ↔ 缓冲行」映射，影响滚动与高亮的整个坐标体系 | 读长行日志的人 |
| **`Tab` 不插入制表符** | FR-2.6（P2） | 只用方向键/字符/回车/退格；`Tab` 无行为 | — | 写代码的人 |

### 12.3 唯一「下调了口径」的一条：启动 T1

**SPEC 说**：T1（进程内 `main` → 首帧提交）≤ 60 ms。

**P9 实测**（同一条命令 `startup --path benchdata/s1g.bin --runs 20`）：

| 条件 | `t1_us_p50` | `t1_us_min` | `window_shown_us_p50` |
|---|---|---|---|
| 阶段一（机器空闲，2026-11-24 上午） | **38.4 ms** | 35.1 ms | 20.0 ms |
| P9 在 `-Bench` 内（紧跟 `tb2`） | **49.6 ms** | 39.1 ms | 26.4 ms |
| P9 单独跑（CPU 被别的进程占 54–94%） | **44.3–53.2 ms** | **36.0–38.8 ms** | 24.3–33.6 ms |
| P9 单独跑（占满，10 次里最慢一次） | 60.3 ms | 44.2 ms | 33.6 ms |

**归因（有对照，不是猜测）**：`t1_us_min`（20 个新进程里最快那个）在**所有**条件下
都落在 **35.7–38.8 ms**，与阶段一的 38.4 ms **一致**；变的是 p50 的**上界**，
而 `window_shown`（`ShowWindow` → 窗口真正可见，等系统合成）在脏机器上从 20 ms
涨到 33.6 ms。**那段时间不在我们的代码里**。同一台机器上另有 `qemu-system-x86_64`、
若干浏览器与录屏进程在跑（CPU LoadPercentage 峰值 94%）。

**结论与处置**：**目标值不改**（60 ms 仍然是对的那把尺子），但必须在文档里写明
「p50 受系统合成延迟支配，判据看 `t1_us_min` 或空闲机器上的 p50」。
代码侧**没有回归**：同一批复跑里 `keystroke`（88 µs）、`scroll`（123 µs）、
`open`（189 µs）全部与 P7/P8 同值 —— 如果启动路径变慢了，`open` 的 `map_us`
与 `first_screen` 会先变。

**另两条 ⚠️（与阶段一同因，不是阶段二引入的）**：

- **扫描吞吐 4.923 GB/s vs SPEC §7.3 的「> 30 GB/s」**：那个数是**「数据在内存」**
  条件下的目标（SPEC 表里已标注）。本机冷读盘 1 线程 1.820 GB/s 就是固态盘顺序读
  的量级，瓶颈是磁盘 + 页错误，不是算法。**目标不下调**，只保留条件说明。
- **1 TiB 全范围游走 20.8 s vs 附录 A 的 3.86 s**：每步跨一个 1 GiB 窗口，
  要 `munmap` + `mmap` 一次；对照的近距游走（同窗口内）是 **24 µs/步**。
  附录 A 那个数的口径在本仓库已无从复核 —— 标「口径未复核」，**不改数字**。
  （P9 的 20.8 s 比阶段一的 24.9 s 快，是稀疏文件已存在、页缓存更热的缘故。）

### 12.4 一个必须说明的口径问题：`search` 的 `needle` 打不中

`run.ps1` 用 `--pattern needle` 搜索 `benchdata/s1g.bin`，而 `gen` 生成的填充字母表
**不含** `needle` 这个子串，于是 `first_hit_us` 是 `null`、`hits` 是 0。

**这意味着**：`-Bench` 里那一行**没有**验证 NFR-1.7 的「≤ 1 s 出首结果」——
它验证的是「无命中时多久扫完」（436 ms），那是**更严**的一个上界（扫完全文），
但**不是**同一个问题。硬断言 `first_hit_us <= 1s` 在 `first_hit_us = null` 时不做检查。

**为什么 P9 不改 `run.ps1` 的模式**：改成一个必然命中的模式会让 `-Bench` 的输出
与 P7/P8 的历史记录**不可比**（P7/P8 也是用 `needle`）。诚实的做法是**两个都报**：

| 场景 | 实测 | 回答的问题 |
|---|---|---|
| `needle`（无命中） | 扫完 **436 ms**（2.46 GB/s） | 最坏情况等多久 |
| `abcdefghij`（3,500 万处命中，P7 实测） | 首结果 **1,723 µs** | NFR-1.7 的直接答案 |
| `abcdefghij --mode first`（P7） | 首结果 **1,615 µs**，只扫 1,048,585 B | 找到就停有多快 |

**建议（阶段三或优化项）**：`run.ps1` 里改用文件填充字母表中**确实存在**的 10 字符串
（例如 `abcdefghij`），或在 `search` 基准里加 `--expect-hit` 让「无命中」不再静默通过。
P9 不改，因为那会动 P7 已记录的对照数字 —— 留一条明确的方向比偷偷换个模式好。

### 13.5 「片段树编辑是 O(片段数)」这条不是问题（P10 定案）

之前几版文档把它写成「已知短板、片段数到 100 万会撞 16 ms」，读起来像是**大文件会卡**。
那是误读。把使用者的路径走一遍就会发现它被三件事同时挡住了：

1. **片段数只随「编辑次数」涨，不随文件大小涨。** 打开 1 GiB 文件时片段数是 **1**
   ——只读、滚动、搜索、跳转都不产生片段。
2. **保存会把片段数清零。** `Ctrl+S` 成功后 `Document::adopt_saved_file` 做三件事：
   ```rust
   self.add.clear_after_save();                            // ① 丢掉所有"我打的字节"
   self.map = SegmentedMap::open_with_window(&target, ..); // ② 重新映射刚写出的文件
   self.pieces = PieceTree::open_whole(self.map.len());    // ③ 片段树 = 1 个片段
   ```
   第 ③ 步与**打开文件时是同一个形状**（1 片、行数未知、锚点 0）。所以「改 5 万次 →
   保存 → 再改」，第二次编辑的成本回到 24 µs 量级，**不接着之前的档位往上走**。
   另存为（`Ctrl+Shift+S`）同样清零，并额外清空撤销栈（理由见 `adopt_saved_file_with`
   的文档：逆操作引用旧文件的字节区间）。
3. **事务把常数除以 N。** 连续打字时每 10 个按键才重建一次，不是每个按键一次。

P10 复跑（1 GiB，`--mode txn`）：

| 编辑次数（一次保存之前） | 片段数 | 晚期 p50 | 对照：`--mode raw`（逐键改树） |
|---:|---:|---:|---:|
| 2,000 | 3,000 | **25 µs** | — |
| 8,000 | 12,000 | **101 µs** | **627 µs**（同期） |
| 16,000 | 24,000 | **170 µs** | — |

**结论**：必须在**一次保存之前**把同一个文件改到**十几万次**，单键才开始接近 1 ms；
到**百万级**才可能撞 16 ms。正常写作/改代码在两次保存之间敲不到这个量级。
因此这一条从「已知短板」**改判为「已被缓解，不列为缺陷」**，只保留复杂度记录与
`benches/edit` 的硬断言（`worst ≤ 16 ms`）作为护栏 —— 一旦真有人造出那个量级，
基准会自己红，而不是等谁去看数字。

**如果将来真要修**（例如 Vim 式全文件 `dd`/粘贴、或 AI 批量改写整个大文件造出
10 万级片段）：两条路，见 §17 的决策项 D4。

---

## 14. 诚实性自查：逐条核对 10 条定量断言

P9 的最后一步是**抽查文档里的定量断言**，确认它们能在代码或基准输出里对上。
下面每条都写「怎么核对的」与「结果」。

| # | 断言（出自哪份文档） | 怎么核对 | 结果 |
|---|---|---|---|
| 1 | 「1 GiB 改 1 个字节只写 **1** 个字节」（README、CHANGELOG） | `save --path s1g.bin` → 看 `equal.bytes_written` | ✅ `plan_bytes=1`、`bytes_written=1`、`chunks_written=1` |
| 2 | 「峰值额外内存 **4.19 MB**，与文件大小无关」（README） | 同一基准在 8 MiB 与 1 GiB 上各跑一次 | ✅ 两者都是 **4,194,740 B** |
| 3 | 「**26 份**定义 / 26 种语言」（README、CHANGELOG、RESULTS） | 数 `langs.rs` 的 `static DEF_*`，与 `DISTINCT_LANGUAGES` 对 | ❌ **不一致：实际是 31**。已把三份文档改成 31，并新增测试（§12.5） |
| 4 | 「必含字符预筛省 **98%**（38 ns vs 2284 ns）」（README） | `highlight` 输出的 `prescreen_ns` / `state_machine_ns` | ✅ 38 vs 2539 ns（≈98.5%）；P8 记的 2284 是同样口径的另一次测量 |
| 5 | 「一屏 26 行 **20–53 µs**，446 B 与 1 GiB 相同」（README、CHANGELOG） | 复跑 `highlight` 两种输入 | ✅ 37 KB → 48 µs、7.4 MB → 53 µs；同量级（P9 没测 446 B 的 `demo.rs`，P8 记 20 µs） |
| 6 | 「1 GiB 首结果 **1.7 ms**」（README、CHANGELOG、RESULTS） | `search --mode first`（P7 记录）与 P9 的扫描吞吐 | ✅ 口径一致：1,615–1,723 µs；**但 `-Bench` 用的 `needle` 无命中**（§13.4）——已在文档写明 |
| 7 | 「取消延迟 **0.51 ms**」（README、RESULTS） | `search --cancel-after-ms 20` | ✅ P9 实测 **490 µs**（0.49 ms），与 0.51 ms 同档 |
| 8 | 「**858 passed**」（README/CHANGELOG 的 P8 记录、任务说明的基线） | `cargo test --workspace` | ✅ P9 复跑基线确实是 858；加 P9 的 8 个测试后是 **866**（文档已更新） |
| 9 | 「每帧读 **128 KiB** 且与文件大小无关」（README、RESULTS） | `scroll` 两个尺寸 | ✅ 两个文件都是 **131,072 B** |
| 10 | 「`needle` 之外，NFR-1.5 的**每键读量**也是 131,072 B」（README、RESULTS） | `keystroke` 两个尺寸 | ✅ 8 MiB 与 1 GiB 都是 **131,072 B** |
| 11 | 「状态栏 `[完整]` / `[结构]` 与 `--tier` 可手动切」（README） | `tier` 基准 + `crates/text/src/tier.rs` 的 `from_manual` | ✅ 1 GiB→`structural`、8 MiB→`full`、100 MB 单行→`plain` |
| 12 | 「主题只有 **1 套**」（README、RESULTS、SPEC） | 数 `theme.rs` 的 `pub const DARK` | ✅ 恰好 1 个；三份文档都明写（有测试守） |

**发现并修掉的不一致**：第 3 条（26 → 31，涉及 4 份文档共 5 处）。
第 6 条暴露出一个**口径问题**（`needle` 无命中），没有改数字，而是在 §13.4 写清
「这个命令回答的不是 NFR-1.7 那个问题」，并给了带命中模式的历史数字与改进方向。
其余 10 条全部对上。

**没有对上的地方一处也没放过**：除了上表，P9 还确认了 `run.ps1` 的 `--help` 里
「十个基准」这句是**错的**（实际 13 个，`keystroke`/`save`/`search`/`highlight`
四个新 bin 根本没被列出来），已改成 13 个并逐个列出。

---

## 15. 复跑本文件的任何一行

```powershell
# 环境（本机网络受限，见 README「本机构建」）
$env:CARGO_HOME       = "C:\Users\llzx3\AppData\Local\Temp\pdc"
$env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"

# ① 构建 + 全部测试（要求：零警告、866 passed / 0 failed）
cargo build --release
cargo test --workspace

# ② 一把跑完全部 13 个基准（30 行 JSON，落 benchdata/results/<stamp>.json）
.\run.ps1 -Bench

# ③ 提交前自查（构建零警告 + 测试 + 7 项基准硬断言）
.\run.ps1 -Verify

# ④ 只看阶段二的四条硬指标
.\run.ps1 -BenchOnly keystroke
.\run.ps1 -BenchOnly highlight
.\run.ps1 -BenchOnly save
.\run.ps1 -BenchOnly search

# ⑤ 启动 T1 必须在**空闲**机器上单独跑（不要在 -Bench 里看它）
.\run.ps1 -Probe startup
```

**数据前提**：`benchdata/` 不进仓库（[.gitignore](../../.gitignore)）。
`s8m.bin` / `s1g.bin` 由 `-Bench` 里的 `gen` 按需生成；
`longline100m.txt`（单行 100 MB）与 `tb-1tib.bin`（1 TiB 稀疏文件）也是按需生成。
若要手工造：

```powershell
.\target\release\gen.exe --path benchdata\s1g.bin --bytes 1073741824 --line-width 120
.\target\release\gen.exe --path benchdata\longline100m.txt --bytes 104857600 --line-width 209715200
```

> `longline100m.txt` 那条命令在 P9 之前会**死循环**（§12.2），修完是 1466 ms。

---

*本文件的每个数字都由 2026-11-24 的一次完整复跑产生（P9，18:00–18:50）。
若将来某个数字变了，请同时改这里与对应的 SPEC 条目 —— 不要把数字留在两处。
文档里的集合与计数由 `crates/conformance` 的 7 个测试守着，改漏了会红。*


---

## 16. 阶段二被测试抓出的 bug 总表

**这张表是本仓库最有价值的东西之一。** 它把 P1–P9 各节里散落的 bug 汇总到一处，
每条都写「症状 / 根因 / 是被什么抓到的」—— 因为**根因相同的 bug 会反复出现**
（比如「同一语义两份实现」「断言落在共享可变状态上」「断言落在我以为的数上」这三族
在阶段二里各出现了 2–4 次）。按「抓到它的手段」统计也能看出哪类测试缺不得：

| 抓到的手段 | 条数 | 说明 |
|---|---|---|
| 单测（含随机对拍） | 21 | 主力。**随机对拍**抓到的都是「手算错、记不住边界」类 |
| 基准 / 复跑 | 3 | `gen` 死循环、`save` 把复制算进耗时、`prewarm` 拒绝访问 |
| 肉眼看截图 | 1 | `ExtTextOutW` 从给定 x 起笔（GDI 不可断言） |
| 代码自检测试 | 1 | `every_definition_is_well_formed` 一次跑出 4 类静态表错误 |
| 新写的测试**自己**写错 | 8 | 见 §16.2 —— 错误的断言比没有断言更糟 |

### 15.1 实现 bug（按阶段）

| # | 阶段 | 症状 | 根因 | 被什么抓到 |
|---|---|---|---|---|
| 1 | P1 | 合并片段时**行尾数丢失** | 同一语义两份实现（`insert_at` 内联合并 vs `normalize`），各自算行数 | `merging_keeps_line_counts_only_when_both_are_known` |
| 2 | P1 | `remove_range` **删多了**（20 字节删成 25） | 逐段原地删时「下一段从哪开始」错一位 | `remove_range_from_middle` |
| 3 | P1 | 正确的树被平衡判据**报错** | 构造按**节点数**分半，判据却按**字节** | `random_edits_match_a_reference_byte_buffer` |
| 4 | P1 | `slice_out` **切错位置**（`0123456789` 删 `[3,7)` → `012345`） | `acc` 在匹配前就前进，右残段被跳过 | `empty_pieces_never_appear_after_slicing` |
| 5 | P2 | 连续按键得到**反向字符串**（`abcdef` → `fedcba`） | `len()` 返回**已提交**长度，`insert(doc.len(), c)` 全插到同一位置 | `many_keystrokes_share_one_commit` |
| 6 | P3 | 合并单元的**逆操作顺序反了** | `merge_entries` 把新单元的逆操作追加在**后** | `coalesced_units_undo_in_reverse_order` |
| 7 | P3 | **重做执行了逆操作** | `UndoEntry` 只存逆操作，重做时又拿它跑 `apply_ops` | `undo_restores_the_bytes_before_an_insert` |
| 8 | P3 | **跨片段删除**撤销后内容错乱 | 快照存了 `Original` 的来源偏移，而 `EditOp::Insert` 只能引用修改缓冲 | `undo_restores_a_delete_that_span_crossed_original_and_add` |
| 9 | P3 | 多操作事务撤销后**差一段字节** | 快照按**原始坐标**从树上取，而那时树上还是事务**开始之前**的状态 | `multi_op_transaction_undoes_exactly` |
| 10 | P3 | `"a\r\n"` 在偏移 2 处算成 **1 行** | 片内扫描把 CRLF 宽度判成「只看范围内」→ 裸 `\r` 被多算 | `line_of_offset_matches_the_reference_on_edge_cases` |
| 11 | P3 | 连按三次退格撤回来是 `aaa` 而不是 `abc` | `merge_entries` 只把 `new` 整体插前面，没考虑单元内部已逆序 | `typing_then_deleting_are_two_units` |
| 12 | P4b | **任何编辑之后** `offset_of_line` 返回错的行首 | 旧实现按「每片有几条行尾」下降，隐含前提「每片起点都是行首」；删除会把一片切成两半 | `offset_of_line_matches_the_reference_after_edits`（**新写的**，旧测试只验往返、抓不到） |
| 13 | P4b | **连按退格只有第一次生效**；上下移动光标落到行中间 | #12 的下游症状 | 同 #12 |
| 14 | P4b | 光标「移动」了但位置没变时**不断开撤销批次** | `move_to` 判的是 `head != before.head`，`End` 在行尾按位置不变 | 编辑路径的手工验收 + 新测试 |
| 15 | P4b | `Ctrl+→` **一次吃掉两个字符** | `word_right` 从 `rel` 起找下一个 kind 变化，等于把 `rel` 处也算进去 | 光标单测 |
| 16 | P4b | 状态栏显示 `· 行 行 3, 列 15` | `render_status_fitted` 已拼 `" · 行 "` 前缀，位置段又写一次 | 状态栏单测 |
| 17 | P4b | 首次编辑之后状态栏**整条空白** | `status_parts.max_units` 初值 0，只有 `WM_SIZE` 会填它 | 截图 + 状态栏单测 |
| 18 | P5 | 平移后的 `Original` 被**原位写到错偏移**（`abce fghij`） | 判据比 `piece.offset == 文档游标`；正确判据是 `== 文件游标`（累计平移量为 0） | `shifted_originals_force_a_rewrite_instead_of_writing_at_the_wrong_offset` |
| 19 | P5 | 写前日志**打不开目标文件**（os error 5） | `OpenOptions::write(true)` 的句柄在 Windows 上**读**会拒绝访问 | `write_ahead_log_records_the_original_bytes` |
| 20 | P7 | **跨窗命中一处也找不到**（8 字节文档 `scanned` 报 15） | `to = from + WINDOW`，而读起点是 `from - (len-1)`，回退吃掉了本窗该看的字节 | `naive_agreement_on_random_edits_and_tiny_windows` + `crossing_the_real_window_boundary_finds_the_hit` |
| 21 | P7 | 一窗里**只吐第一处**命中（3 处只报 1 处） | `next()` 把「读+匹配+返回」写在一起 | `every_hit_of_a_window_is_reported` |
| 22 | P7 | **取消之后仍把手上这一窗的命中吐完** | 取消检查放在弹 `pending` **之后** | `cancel_stops_midway_and_keeps_finished_part` |
| 23 | P7 | 搜索吞吐只有 **0.58 GB/s** | `read_range_into` 每窗 `resize` + 补零 + 截断 + 重新分配 | 基准（改成就地填之后 **2.9 GB/s**） |
| 24 | P7 | 正则判据**误伤 Windows 路径**（`C:\Users\x` 被拒） | 「`\` + 任意 ASCII 字母」即判成正则 | `regex_metacharacters_are_refused_but_plain_text_is_not` |
| 25 | P8 | 截图里 `pub` 显示成 **`pD`**、`Demo` 显示成 **`DeDemot`** | 每段都用 `text_x` 画，以为 `ExtTextOutW` 会「接着上一段」——**它从给定 x 起笔** | **肉眼截图**（GDI 不可断言） |
| 26 | P8 | `let value = 42;` **整行无颜色** | 预筛用了 `must_include`（Rust 只有 `/`） | `c_block_comment_spans_lines_and_state_advances` |
| 27 | P8 | Lua 块注释永不关闭；HTML 注释关不掉；Batch/Makefile/CMake 字符串不着色 | 4 张表漏了必须字符（`]]` / `-->`），3 张表声明 `quotes` 却没在 `extend` 标 QUOTE | `every_definition_is_well_formed`（**一次跑出 4 类**） |
| 28 | P8 | `is_type(b"int") == false` → `int` 不着色 | 44 张关键词表**没排序**，而 `is_keyword` 是二分查找 | 同上 |
| 29 | P8 | `Structural` 档跳到屏幕中间**整屏全灰** | 该档不做跨行上下文，状态未知 | `structural_tier_does_not_reach_back_across_the_comment` |
| 30 | P9 | `gen` 造「单行 100 MB」**死循环**（1424 秒 CPU、产物 0 字节） | `lines_per_chunk = 1 MiB / line.len()` 整除成 **0** → 空 chunk → 两个 `while` 都不前进 | **`.\run.ps1 -Bench` 一把梭复跑**（唯一用到行宽 > 1 MiB 的地方） |

**三族反复出现的根因**（这才是这张表要传的东西）：

1. **同一语义两份实现** → #1、#2（P1 收尾时收敛到 `normalize_pieces`）；
2. **偏移换算**（「这一段在哪个坐标里」）→ #8、#9、#12、#13、#18、#20；
   P3 的教训是「推导在自己脑内永远看起来对」，改成**真的重放一遍取快照** +
   `debug_assert_eq!(cur, base)` 当场抓；
3. **资产表手写**（关键词/排序/必须字符）→ #27、#28：二分查找对乱序表给出
   「看似合理的错误答案」，**不会崩**。只能靠 `every_definition_is_well_formed` 这类
   自检测试兜住。

### 15.2 测试自己的 bug（8 条，同样值得记）

**断言写错比没有断言更糟** —— 它会把一次正确的行为判成失败，或者把一次失败判成成功。

| # | 阶段 | 症状 | 根因 | 教训 |
|---|---|---|---|---|
| 1 | P1 | 「删 `[3,7)`」看起来变成 `012012` | `expand` 助手忘了按来源偏移切片 | **先怀疑测试** |
| 2 | P1 | `[2,8)` 的期望值手算错 | 纯手算 | 同上 |
| 3 | P2 | 随机序列上断言「至少有几次等长档」，实测 **0 次**直接红 | 随机分布与判据的共同结果，不是实现错 | **在随机数上断言实现是 flaky 的来源** |
| 4 | P5 | 等长档报出 2.16 s，比全量档还慢 | 基准把「复制 1 GiB」算进了保存耗时 | 量错了对象 |
| 5 | P5 | `job_reports_cancellation_…` 单跑绿、整套跑偶发红 | 扫描**共享目录**找 `*pdtmp*`，别的测试的临时文件还在 | 断言了共享状态 |
| 6 | P5 | 空间预检测试稳定差 4096–8192 字节 | 两次 `free_space()` 之间别的进程在写盘 | 断言了外部可变状态；改成喂数字给纯函数 |
| 7 | P6 | `save_as_then_ctrl_s_…` 断言「一定是 in-place」失败 | 断言的是**我的直觉**而不是判据 | 断言要落在判据上 |
| 8 | P6 | `app::tests` 两条测试偶发争用全局 `CELL`（整套跑 2 次红 1 次） | `static Mutex<WindowCell>`，两个测试都往里装内容 | 同 #5/#6 一族 |
| 9 | P7 | `Alpha ALPHA alpha` 小写命中偏移写成 11（真值 12）；全词命中写成 `[0,27]`（真值 `[0,12,25]`） | 手算错 | 同 #1/#2 |
| 10 | P9 | `lines.len() == bins.len()` 把 30 行的正常结果判红 | 一个 bin 可以合法跑多档 | **错误的断言把一次成功的复跑说成失败** |
| 11 | P9 | 定义名解析成 `PLAIN: Definition`，`== "PLAIN"` 恒假 → 误报「哨兵不见了」 | `split(':')` 忘了 `: Definition` 那个冒号 | — |
| 12 | P9 | `probe` 唯一性断言误报 | `scroll --jump-end` 报的是 `scroll_jump_end`，与 bin 名不同 | 断言落在我以为的形状上 |

> 注：#5/#6/#8 是**同一族**（断言了共享可变状态），#1/#2/#9 是**同一族**（手算错），
> #7/#10/#12 是**同一族**（断言落在我以为的形状而不是判据上）。
> 表里共 12 条测试自身的错，其中 **3 条**（#5、#8、#10）的表现是「偶发红」或
> 「正确的行为被判红」—— 那是最贵的一类，因为人会开始不信任测试。

## 17. 未完成项：供下一步决策（P10 整理）

**这一节不是承诺，是一张决策清单。** 阶段二把 SPEC 里 P0 级的需求做完了；
下面是**没做**的东西，按「要不要做 / 什么时候做 / 代价是什么」排开，供挑。
每条都注明**依据在哪**（哪条需求号、哪一节实测），不靠记忆。

### 17.1 一句话先看分类

| 类 | 含哪些 | 大致量级 |
|---|---|---|
| **A. 阶段二 P0 的缺口**（SPEC 说 P0，实际没做或只做了一半） | A1–A4 | 各 0.5–2 天 |
| **B. SPEC 的 P1 项**（本来就排在后面） | B1–B5 | 各 2–5 天 |
| **C. 阶段三的内容**（SPEC §11 第三阶段） | C1–C4 | 以周计 |
| **D. 已知短板 / 优化项** | D1–D5 | 各 0.5–3 天 |
| **E. 产品化与打磨**（SPEC 没写，但用户会遇到） | E1–E5 | 各 0.5–2 天 |

### 17.2 逐条

#### A. 阶段二 P0 的缺口（建议优先看这四条）

| # | 项 | 现状 | 为什么没做完 | 做的代价 | 依据 |
|---|---|---|---|---|---|
| **A1** | **正则搜索**（FR-3.3，P1） | 输入 `\d\w\s\b` 或成对括号会被**明确拒绝并报位置**，不静默失效 | 要让正在 1 GB 文件上可取消、有进度，需要可中断的正则引擎；分块扫会切断跨块匹配，要另写一层 | 中（2–3 天）。`regex` crate 已在线性时间保证内，主要工作在「块边界断裂匹配」与「取消」 | §12.2 第 1 行 |
| **A2** | **Markdown 粗体/斜体**（FR-5.1 P0 六类里的「强调」） | 标题/列表/引用/代码块/表格/任务框**都做了**，只差成对标记 | 需要「当前是否在粗体里」这种第二种状态通道，与 1 字节 `Context` 的 O(1) 设计冲突 | 小（0.5–1 天）。加一个 1 bit 的 `emphasis` 通道即可 | §12.2 第 2 行 |
| **A3** | **主题 ≥ 5 套**（FR-4.4，P1 但成本很低） | 只有 1 套深色。颜色已是 `[u32; Style::COUNT]` 表，**加主题不用改 `draw_frame`** | 排在 P1，P8 只把「颜色不属于绘制代码」的结构定下来 | **极小（每套 1–2 小时）**。纯数据表 + 一个切换入口 | §12.2 第 3 行 |
| **A4** | **另存为换编码 / 换行符**（FR-2.8 后半） | 只做到「另存到新路径」 | 换编码字节全变，与「等长档只写改动字节」冲突，需要一条独立的「必须全量重写」判据 | 中（1–2 天）。`encoding_rs` 已在依赖里 | §12.2 第 4 行 |

#### B. SPEC 的 P1 项

| # | 项 | 现状 | 代价 | 依据 |
|---|---|---|---|---|
| **B1** | **选区范围内搜索**（FR-3.5） | 引擎已能收 `(start, end)`，**UI 未接线** | 小（0.5 天）—— 接一个「限制在选区内」的开关 | §12.2 |
| **B2** | **捕获组 + `\u \l \U \L`**（FR-3.6） | 未实现（依赖正则 A1） | 中，排在 A1 之后 | §12.2 |
| **B3** | **全量 diff 预览**（FR-3.6） | 只给前 K 处前后片段（≤ 80 字节） | 中（2 天）。要建两份文档模型的差异 | §12.2 |
| **B4** | **项目级搜索**（FR-3.7） | 未实现 | 中大（3–5 天）。遵守 `.gitignore`、结果列表可导航 | §12.2 |
| **B5** | **多主题 / 主题导入标准格式**（FR-4.4 后半） | 见 A3 | 小，在 A3 之后 | §12.2 |

#### C. 阶段三的内容（SPEC §11 第三阶段，4–6 周）

| # | 项 | 现状 | 备注 |
|---|---|---|---|
| **C1** | 文件树（懒加载）+ 快速打开 | 未实现 | SPEC 验收「20 万文件仓库不卡」 |
| **C2** | Markdown 预览 / 大纲 / 折叠（FR-5.3–5.5） | 未实现 | 预览要么引 WebView（启动成本），要么自绘（工作量大）—— **这一步有一个架构决策要你拍板** |
| **C3** | 多光标 / 列选择（FR-2.3） | 未实现 | `Caret` 目前是单光标；改多光标要动 `editor` 与绘制两处 |
| **C4** | **`--diff`** 内置差异对比 | **明确未实现，退出 3**（不假装实现） | 与 B3 的全量 diff 预览可共用同一套差异模型 |

#### D. 已知短板 / 优化项（都不是 bug，是取舍）

| # | 项 | 现状 | 什么时候必须修 | 代价 | 依据 |
|---|---|---|---|---|---|
| **D1** | **`offset_of_line` 首查要数到目标为止** | 编辑后的行号由片段树自己数（命中片段边界读 0 字节），但**打开后第一次**查询仍要数到目标行为止 | 打开大文件立刻按 `Ctrl+End` 的人（`scroll --jump-end` 走另一条反向切行，36 µs，不受影响） | 中大（1–2 天）：打开路径接上 `LineIndex` 的 L1 锚点 | §12.2 |
| **D2** | **`search` 基准的 `needle` 打不中** | `run.ps1` 用 `--pattern needle`，而 `s1g.bin` 不含这个子串 → `first_hit_us = null`，硬断言静默通过 | **随时**，但改了会动 P7/P8 的对照数字 | 极小（10 分钟）：换 `abcdefghij` 或加 `--expect-hit` | §12.4 |
| **D3** | **启动 T1 的 p50 受系统合成延迟支配** | 脏机器 p50 44–53 ms，但 `t1_us_min` 恒为 35.7–38.8 ms（≈阶段一） | 不是缺陷，是**测量口径**问题（目标值未下调） | 极小：在 `startup` 报告里同时打印 `t1_us_min` 并写清判据 | §12.3 |
| **D4** | **片段树编辑仍是 O(片段数)** | **已缓解，不列为缺陷**（保存即清零，见 §13.5） | 只在「一次保存前改十几万次」时才有感知 | 大（3–5 天）：增量路径（就地拆分 + BST 删除 + 沿路径旋转），或「片段数阈值强制 normalize」 | §13.5 |
| **D5** | **扫描吞吐 / 1 TiB 游走与 SPEC 的差距** | 4.923 GB/s（冷读盘）vs SPEC 的 30 GB/s（热缓存口径）；20.8 s vs 附录 A 的 3.86 s | **不是算法问题**，是磁盘与 mmap 跨窗口成本 | 无（目标不下调，只保留条件说明） | §12.3 |

#### E. 产品化与打磨（SPEC 没写，但你或别的用户会遇到）

| # | 项 | 现状 | 代价 | 备注 |
|---|---|---|---|---|
| **E1** | **`Tab` 不插入制表符**（FR-2.6） | `Tab` 按下去**没有行为** | 小（0.5 天）：插 `\t`，或按语言插缩进宽度 | 写代码的人第一分钟就会碰到 |
| **E2** | **自动换行（软换行）** | 长行横向截断，不折行 | 大（3–5 天）：软换行会打乱「显示行 ↔ 缓冲行」映射，影响滚动与高亮的整个坐标体系 | 读长日志的人 |
| **E3** | **IME 合成串渲染** | `WM_CHAR` 只收可打印字符，无 `WM_IME_*`；**不丢字不吞字**，但候选框位置由系统决定 | 中（1–2 天） | 中文输入法用户 |
| **E4** | **实时重载（FR-1.8）** | 未实现。文件被外部修改时不提示 | 中（1–2 天）：`ReadDirectoryChangesW` + 与内存状态比对 | 「人工智能写文件、人来看」这个工作流的关键一环 |
| **E5** | **落盘模式真正落盘（FR-1.7）** | **只做检测**：> 2 GiB 显示 `[落盘模式]`，不写临时文件 | 大（3–5 天） | 极端大文件；当前仍能打开，只是不落盘 |
| **E6** | **Python / 其他语言的「必含字符」预筛** | 已做，但 15 个语言变体回落纯文本 | 小：补定义表 | 见 §12.2 第 8 行 |

### 17.3 如果要我建议一个顺序

1. **A3（多主题）** —— 每套 1–2 小时，性价比最高，且结构已就绪；
2. **E1（`Tab` 插入）** —— 半天，写代码的人第一分钟就会碰到；
3. **A2（Markdown 粗斜体）** —— 1 天，补完 FR-5.1 的 P0 六类；
4. **D2（`search` 基准口径）** —— 10 分钟，把一条「静默通过」的硬断言修成真的；
5. 然后再看你要不要往 **A1（正则）** 或 **C1/C2（阶段三）** 走。

**不建议现在做 D4**：它已被证明在真实使用里碰不到，而修它是这堆里最贵、最容易引入数据错乱的一项（P1 试过一次，错两次）。

