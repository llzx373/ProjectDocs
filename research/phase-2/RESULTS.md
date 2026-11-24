# 阶段二进度记录（P0–P5）

> **这份文档是进行中的记录，不是阶段二验收。** 阶段二要交付「编辑与高亮」。
> 现在**数据层与界面都能编辑、能撤销，也能保存**（P2–P5）；**语法高亮与搜索替换**
> 还没做，那是 P6 起的部分。
>
> 数字采集时间：2026-11-24，本机（Windows 11 x64，Rust stable，`--release`）。
> 阶段一的完整验收见 [../phase-1/RESULTS.md](../phase-1/RESULTS.md)。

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

*本文件的每个数字都由 2026-11-24 的一次复跑产生。阶段二未完（P6 起：另存为、
未保存确认、语法高亮、搜索替换）。*
