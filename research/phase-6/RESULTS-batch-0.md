# 阶段六批次 0 成果 —— 探针与基线

> **这份文档是实测，不是计划。** 计划与需求在 [PLAN.md](PLAN.md)。
> 批次 0 的目的只有一个：**在写任何 chrome 代码之前，用探针确认自绘标题栏的配方
> 可行**（PLAN §7 的风险 1/2/3），以及量下当前的基线数字。

---

## 0. 一句话结论

**候选 A 成立，候选 B 不成立。** 配方是：

```
WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
+ WM_NCCALCSIZE（wParam=TRUE 时返回 0）
+ ShowWindow 之后补一次 SetWindowPos(SWP_FRAMECHANGED)     ← 缺这一条就前功尽弃
+ 最大化时按「(窗口 - 工作区) / 2」现算内缩                  ← 不能用 SM_CXSIZEFRAME
```

实测（本机 4K / 200% DPI / 工作区 3840×2064）：

| 候选 | 正常态客户区 = 整窗 | 最大化客户区 = 工作区 |
|---|---|---|
| **A**（上面那套） | ✅ **900×600**（= 窗口） | ✅ **3840×2064**（= 工作区） |
| B（`WS_OVERLAPPEDWINDOW` + `DwmExtendFrameIntoClientArea(1,1,1,1)`） | ❌ 874×529（系统仍扣边框） | ❌ 3840×2019（少了 45 px） |

**所以 PLAN §4.5 的「候选 A / 候选 B」定为 A。Plan B（降级成交付菜单+工具栏）不触发。**

---

## 1. 三个「第一版错了」的地方（这是本批次最有价值的部分）

探针的第一版三处都错了，而且每一处都**看起来是对的**。记下来，因为产品代码会
踩同一批坑。

### 1.1 `GWLP_USERDATA` 要在 `WM_NCCREATE` 里写，不能在建窗之后

第一版：

```rust
let hwnd = CreateWindowExW(...);       // ← WM_NCCALCSIZE 在这期间就来了
SetWindowLongPtrW(hwnd, GWLP_USERDATA, kind);   // ← 太晚
```

`WM_NCCALCSIZE` 在 `CreateWindowExW` **期间**到达，那时标记还没写进去，窗口过程读到
`kind = 0` → 走 `DefWindowProcW` → 系统按 `WS_THICKFRAME` 扣掉 12 px。

**现象**：`client_eq_window == false`（876×576 vs 900×600），而那看起来
就像「NCCALCSIZE 配方不奏效」。

**正确做法**：在 `WM_NCCREATE` 里从 `CREATESTRUCTW.lpCreateParams` 取出标记。

> 这条对产品代码同样成立：`chrome` 模式需要在**建窗之前**就把「这是 modern 还是
> classic」告诉窗口过程，只能经由 `lpCreateParams`。

### 1.2 `ShowWindow` 之后必须补一次 `SWP_FRAMECHANGED`

即使 `WM_NCCALCSIZE` 已经正确返回 0，`ShowWindow` 之后系统**又**按
`WS_THICKFRAME` 重算了一次 NC 区，把客户区覆盖回 876×576。

诊断日志（每一条都是一次 `WM_NCCALCSIZE`）：

```
nccalc: kind=1 wparam=0    ← 创建期间，返回 DefWindowProc
nccalc: kind=1 wparam=1    ← 创建期间，返回 0（客户区 = 整窗）
nccalc: kind=1 wparam=1    ← ShowWindow 之后，返回 0
...（此时客户区仍然是 876×576）
```

补上 `SetWindowPos(SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER)`
之后才变成 900×600。

**这是本探针抓到的最重要一条**：没有它，配方「看起来完全正确」但客户区就是不对。

### 1.3 最大化的内缩不能用 `SM_CXSIZEFRAME + SM_CXPADDEDBORDER`

第一版用那两个常量（本机 96 DPI 口径是 5 + 8 = 13），而实测：

```
window=3864×2184   work_area=3840×2064   → 每边要收 12 / 60，不是 13
```

`SM_CXSIZEFRAME` 与 `SM_CXPADDEDBORDER` 在本机**两者的 96 / 192 DPI 口径完全相同**
（都是 5 与 8），也就是说它们不随 DPI 变；而最大化时窗口溢出的那一圈是随 DPI 变的。

**正确做法**：现算

```rust
let dx = (window.width()  - work_area.width())  / 2;
let dy = (window.height() - work_area.height()) / 2;
p.rgrc[0] = 工作区（左上 + 偏移，宽高 = 工作区）
```

实测结果是 `client_eq_work = true`（3840×2064）。

---

## 2. 探针**测不到**的两件事（如实记录，不假装测过）

| 项 | 为什么测不到 | 怎么验收 |
|---|---|---|
| **DWM 阴影** | `DwmGetWindowAttribute(DWMWA_BORDER_COLOR)` 在本机返回失败（Win10 不支持该属性） | 人眼：批次 1 完成后看窗口四周有没有阴影 |
| **Aero Snap** | 要模拟真实的标题栏拖动 + 系统的 Snap 判定，PostMessage 做不到（`HTCAPTION` 的移动循环由系统内部驱动） | 人眼：拖窗口到屏幕顶部/左/右缘，看是否吸附 |

两件都**不是**「应该可以」—— 它们是**已知未验证项**，写在 PLAN §7 的风险表里。
若人眼验收发现阴影没了，触发 Plan B（PLAN §7）。

---

## 3. 系统度量（本机实测，供日后对照）

| 常量 | 96 DPI 口径 | 192 DPI 口径 | 备注 |
|---|---:|---:|---|
| `SM_CXSIZEFRAME` | 5 | 5 | **不随 DPI 变** |
| `SM_CXPADDEDBORDER` | 8 | 8 | **不随 DPI 变** |
| `SM_CYCAPTION` | 45 | 45 | **不随 DPI 变** |

> 三条都是「用 `GetSystemMetricsForDpi(…, 192)` 与 `GetSystemMetrics(…)` 得到同一个值」。
> 这直接否掉了 1.3 那条错误假设 —— 也是 1.3 的根因。

工作区：**3840×2064**（4K，任务栏在底部，高 96 物理像素 → 2160 − 96 = 2064）。

---

## 4. 基线数字（批次 0.1）

| 指标 | 命令 | 值 |
|---|---|---|
| 构建 | `cargo build --release --workspace` | 0 warnings |
| 测试 | `cargo test --release -p projectdocs-shell` | **789 passed / 0 failed** |
| 文档一致性 | `cargo test --release -p projectdocs-conformance` | 20 passed |

> T1 / T3 / scroll / keystroke 的基线**没有在本批次重跑**：它们是「批次 1 改完之后
> 是否回归」的对照，应当在批次 1 的**同一次会话、同一份页缓存状态**下成对测量
> （阶段一 §3.1 的教训：跨会话比绝对值会误判）。批次 1 会成对跑并写在这里。

---

## 5. 探针代码的去向

**已删除。** 它是一个独立的小 crate（`.hidden/chrome-probe/`，临时加 `windows`
依赖），只在批次 0 期间存在，不进 workspace、不进 `Cargo.toml`。

结论（§1 的三条修正 + §3 的度量）已经完整写在这里，批次 1 照它实现即可 ——
留一份探针代码在仓库里，反而是「它到底是产品代码还是工具」这个问题的长期噪音。

> 唯一值得保留的是**诊断手段**：那几行 `eprintln!("nccalc: kind=… wparam=…")`
> 是定位 §1.1 与 §1.2 的关键。批次 1 实现 `chrome` 模式时应当留一个
> `PDC_DEBUG_CHROME` 开关做同一件事（PLAN §4.11 已列）。
