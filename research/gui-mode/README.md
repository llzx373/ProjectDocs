# research/gui-mode — GUI 开发模式调查

本目录是 [SPEC.md](../../SPEC.md) 附录 B「技术选型」的**调查与实测依据**，不包含产品代码。

| 文件 | 内容 |
|---|---|
| [GUI-DEV-MODE.md](GUI-DEV-MODE.md) | **第一阶段报告**：选型结论、本机启动实测、待验项、开工建议 |
| [Q-INVESTIGATION.md](Q-INVESTIGATION.md) | **第二阶段报告**：自建 UI 的未决问题实测（推翻了两条第一阶段结论） |
| [LEFTOVERS.md](LEFTOVERS.md) | **第三阶段报告**：遗留问题实测（字形回退、WARP 接管）与原生 Win32 决策记录 |
| [data/](data/) | 实测原始数据（CSV）+ 聚合统计（JSON） |
| [probes/](probes/) | 九个测量探针 + 两个统一脚本 + 一个 PE 导入表读取器 |
| [verify_claims.mjs](verify_claims.mjs) | 把三份报告里的每个数字对回数据文件（71 条 × 3） |

## 测量口径（读数据前必看）

**进程创建 → 首帧提交，只算进程内部。**

```
进程创建 ──[CRT/std]──> main ──[建窗/设备/绘制]──> 首帧提交 ──[DWM 合成]──> 屏幕像素
        └──────────── 计到这里为止 ────────────┘          └── 不计入，单列 ──┘
```

- 「首帧提交」：GDI 路径取 `DwmFlush` 返回；D3D11 路径取首次 `Present` 返回。
- DWM 合成与显示器刷新对齐（0–16.7 ms/屏）不计入指标，但在第一阶段报告 §4.4 单列。
- 时间戳来自 `GetSystemTimePreciseAsFileTime`（100 ns 粒度），阶段间隔用 `QueryPerformanceCounter`。

## 复跑

```powershell
# 1) 网络：本机直连 crates.io 的 api/static 域名会 DNS 失败，cargo 需要代理。
#    probes/config.toml 已配置 http.proxy = "http://127.0.0.1:7890"。
#    若你的代理端口不同，改那个文件即可。

# 2) 构建全部探针（注意 q2_d3d11_link 需要两个 profile，见下）
Get-ChildItem research/gui-mode/probes -Directory |
    Where-Object { Test-Path (Join-Path $_.FullName 'Cargo.toml') } |
    ForEach-Object { Push-Location $_.FullName; cargo build --release; Pop-Location }

# q2 的 static 变体（导入表里带 d3d11.dll）单独编一份
Push-Location research/gui-mode/probes/q2_d3d11_link
cargo build --release --features link_static --target-dir target-static
Pop-Location

# 3a) 第一阶段基线（已冻结，一般不用重跑）
pwsh -File research/gui-mode/probes/run_all.ps1 -Runs 30

# 3b) 第二阶段开放问题矩阵
pwsh -File research/gui-mode/probes/run_q.ps1 -Runs 30
```

产物：`data/gui-baseline-<stamp>.{csv,json}` 与 `data/q-<stamp>.{csv,json}`。

## 复跑已验证到哪个程度

| 检验 | 结果 | 说明 |
|---|---|---|
| 九个探针全部 `cargo build --release` 零错误 | ✅ | 2026-11-23 验证 |
| **隔离 `CARGO_HOME` + 全新 `CARGO_TARGET_DIR` 从零构建** | ✅ 2.4 s | 依赖解析、下载、编译全链路走通（新机器可复现，不依赖本机缓存） |
| 重建后数值与已提交基线同量级 | ✅ | `p1c_scanout` 重建后 43.9–60.9 ms vs 基线 p50 54.37 ms |
| 内部链接全部可解析 | ✅ | 三份报告 + 本文件的相对链接逐条 `Test-Path` |
| **报告数字与数据一致** | ✅ 213/213 | `node verify_claims.mjs`：71 条声明 × 3 份文档 |

> **噪声量级**：`p1c_scanout` 的「到首帧提交」在 30 次内为 40.9–77.8 ms，主因是 `CreateWindowExW`（14.7–33.9 ms）
> 与等 DWM 合成（3.0–21.7 ms）的系统侧抖动。**比较两次结果时只比 p50，不要比单次值。**

## 探针一览

### 第一阶段（启动路径基线）

| 探针 | 一句话回答的问题 | 第三方依赖 |
|---|---|---|
| `p0_baseline` | 应用内部（main → 提交）到底花多少？ | 无 |
| `p1c_scanout` | **纯 Win32 + GDI** 画一帧要多少？（能力地板） | 无（只声明系统 DLL 的 FFI） |
| `p1d_lazy` | 分层启动：GDI 先出像素、D3D11 延后，可行吗？ | `windows` 0.62 |
| `p1_d3d11` | **winit + D3D11** 从入口到首帧 Present 的分解 | `winit` 0.30.13 + `windows` 0.62 |
| `p1b_devsel` | 设备创建归因：驱动类型 / 适配器 / **释放后重建** | `windows` 0.62 |

### 第二阶段（自建 UI 的未决问题）

| 探针 | 一句话回答的问题 | 第三方依赖 |
|---|---|---|
| `q2_d3d11_link` | 导入表里有没有 `d3d11.dll`，影响首帧吗？ | 无（裸 FFI） |
| `q3_winit_show` | winit `set_visible` 的 ~100 ms 是什么？ | `winit` 0.30.13 |
| `q3b_show_internals` | 同样的事用纯 Win32 做要多少？（对照） | 无（裸 FFI） |
| `q4_devattr` | 设备创建 265 ms 归因：**并发创建 vs 释放后重建** | 无（裸 FFI） |
| `q5_fonts` | 字形回退与首次排版：fontique+skrifa vs DirectWrite | `fontique` 0.13 + `skrifa` 0.50 + `windows` 0.62 |
| `q6_warp_swap` | WARP 首帧 + 硬件接管能否不重建窗口 | 无（裸 FFI） |
| `pe_imports.mjs` | 任意 exe 的导入表里有哪些 DLL、各多少个函数 | Node.js 内置 |

**新增探针的规矩**：先写清「它回答哪一个问题」，再写实现；输出一行 JSON，字段以 `_ms` / `_us` 结尾，脚本会自动识别并聚合。

## 数据局限（不要过度解读）

- **单机**：Ryzen 9 3950X + RTX 3090 + 3 显示器 + 双图形适配器 + build 26300。只能当「本机地板」，不是产品承诺。**设备创建的 265 ms 尚未在异机验证**，可能与本机 NVIDIA 驱动有关。
- **非冷启动**：同一 boot 内连续测量，页面缓存与驱动已热。重启后的真冷启动会更慢。
- **Defender 关闭**：本机实时保护处于 Passive Mode，数字不含病毒扫描开销；真实用户机器更慢。
- **`DwmFlush` ≠ `Present`**：两条路径的「到首帧提交」不能直接横向相减，第一阶段报告 §3.1 已给出对照说明。
- **裸 FFI 的坑**：`D3D11CreateDevice` 是 10 个参数（漏 `FeatureLevels` 会得到 `E_INVALIDARG`）；`IDXGIAdapter1::GetDesc1` 在 vtable 是 slot 10 不是 12。第一版探针曾因此测出假数据，详见 [Q-INVESTIGATION.md §7](Q-INVESTIGATION.md)。

