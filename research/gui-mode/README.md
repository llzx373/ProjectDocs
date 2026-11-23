# research/gui-mode — GUI 开发模式调查

本目录是 [SPEC.md](../../SPEC.md) 附录 B「技术选型」的**调查与实测依据**，不包含产品代码。

| 文件 | 内容 |
|---|---|
| [GUI-DEV-MODE.md](GUI-DEV-MODE.md) | **调查报告**：调查方法、本机实测、结论、待验项、开工建议 |
| [data/](data/) | 实测原始数据（CSV）+ 聚合统计（JSON） |
| [probes/](probes/) | 五个测量探针的源码与统一脚本 |

## 测量口径（读数据前必看）

**进程创建 → 首帧提交，只算进程内部。**

```
进程创建 ──[CRT/std]──> main ──[建窗/设备/绘制]──> 首帧提交 ──[DWM 合成]──> 屏幕像素
        └──────────── 计到这里为止 ────────────┘          └── 不计入，单列 ──┘
```

- 「首帧提交」：GDI 路径取 `DwmFlush` 返回；D3D11 路径取首次 `Present` 返回。
- DWM 合成与显示器刷新对齐（0–16.7 ms/屏）不计入指标，但在报告 §4.4 单列。
- 时间戳来自 `GetSystemTimePreciseAsFileTime`（100 ns 粒度），阶段间隔用 `QueryPerformanceCounter`。

## 复跑

```powershell
# 1) 网络：本机直连 crates.io 的 api/static 域名会 DNS 失败，cargo 需要代理。
#    probes/config.toml 已配置 http.proxy = "http://127.0.0.1:7890"。
#    若你的代理端口不同，改那个文件即可。
#    注意：cargo 的 http.proxy 只对 remote registry 生效，索引与 .crate 下载都走它，无需额外设环境变量。

# 2) 构建全部探针
Get-ChildItem research/gui-mode/probes -Directory |
    Where-Object { Test-Path (Join-Path $_.FullName 'Cargo.toml') } |
    ForEach-Object { Push-Location $_.FullName; cargo build --release; Pop-Location }

# 3) 跑全部探针，30 次/探针，落盘到 data/
pwsh -File research/gui-mode/probes/run_all.ps1 -Runs 30
```

产物：`data/gui-baseline-<stamp>.csv`（原始）与 `.json`（min/p50/mean/max 聚合 + 机器信息）。

### 复跑已验证到哪个程度

| 检验 | 结果 | 说明 |
|---|---|---|
| 五个探针全部 `cargo build --release` 零错误零警告 | ✅ | 2026-11-23 验证 |
| **隔离 `CARGO_HOME` + 全新 `CARGO_TARGET_DIR` 从零构建** | ✅ 2.4 s | 依赖解析、下载、编译全链路走通（证明新机器可复现，不依赖本机缓存） |
| 重建后数值与已提交基线同量级 | ✅ | `p1c_scanout` 重建后 43.9–60.9 ms vs 基线 p50 54.37 ms；差异属测量噪声（见下） |
| 内部链接全部可解析 | ✅ | 报告、本文件、根 README 的相对链接逐条 `Test-Path` |
| **报告数字与数据一致** | ✅ 65/65 | `node verify_claims.mjs` 逐条校验：报告里每个数字都必须在数据里找得到出处 |

> **噪声量级**：`p1c_scanout` 的「到首帧提交」在连续多次运行中为 40.9–77.8 ms（基线 30 次的 min/max），
> 主因是 `CreateWindowExW`（14.7–33.9 ms）与等 DWM 合成（3.0–21.7 ms）两项的系统侧抖动。
> **比较两次结果时请用 p50，不要用单次值。**

## 探针一览

| 探针 | 一句话回答的问题 | 第三方依赖 |
|---|---|---|
| `p0_baseline` | 应用内部（main → 提交）到底花多少？ | 无 |
| `p1c_scanout` | **纯 Win32 + GDI** 画一帧要多少？（能力地板） | 无（只声明系统 DLL 的 FFI） |
| `p1d_lazy` | 分层启动：GDI 先出像素、D3D11 延后，可行吗？ | `windows` 0.62 |
| `p1_d3d11` | **winit + D3D11** 从入口到首帧 Present 的分解 | `winit` 0.30.13 + `windows` 0.62 |
| `p1b_devsel` | 设备创建 240 ms 归因：驱动类型 / 适配器 / 第二次创建 | `windows` 0.62 |

**新增探针的规矩**：先写清「它回答哪一个问题」，再写实现；输出一行 JSON，字段以 `_ms` 或 `_us` 结尾，`run_all.ps1` 会自动识别并聚合。

## 数据局限（不要过度解读）

- **单机**：Ryzen 9 3950X + RTX 3090 + 3 显示器 + 双图形适配器 + build 26300。只能当「本机地板」，不是产品承诺。
- **非冷启动**：同一 boot 内连续测量，页面缓存与驱动已热。重启后的真冷启动会更慢。
- **Defender 关闭**：本机实时保护处于 Passive Mode，数字不含病毒扫描开销；真实用户机器更慢。
- **`DwmFlush` ≠ `Present`**：两条路径的「到首帧提交」不能直接横向相减，报告 §3.1 用「其中与图形栈无关的部分」来做可比对照。


