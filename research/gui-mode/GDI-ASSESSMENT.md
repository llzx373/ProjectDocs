# GDI / GDI+ 方案可行性评估 — 第四阶段

| 项 | 内容 |
|---|---|
| 状态 | 结论已定：**GDI 可作 T1 首像素路径与降级路径，不可作长期主渲染路径；GDI+ 否决** |
| 日期 | 2026-11-23 |
| 上游 | [GUI-DEV-MODE.md](GUI-DEV-MODE.md)（选型）、[Q-INVESTIGATION.md](Q-INVESTIGATION.md)、[LEFTOVERS.md](LEFTOVERS.md) |
| 数据 | [data/gdi-20261123_232029.json](data/gdi-20261123_232029.json)（30 次/组，7 组，共 210 次） |
| 探针 | [probes/p2_gdiplus](probes/p2_gdiplus)、[probes/run_gdi.ps1](probes/run_gdi.ps1) |
| 截图 | [data/coverage/](data/coverage/)（GDI 与 GDI+ 画同一句文本） |
| 复跑 | `pwsh -File probes/run_gdi.ps1 -Runs 30` |

口径不变：**进程创建 → 首帧提交，只算进程内部**（GDI 路径取 `DwmFlush` 返回，与 `p1c_scanout` 一致）。

---

## 0. 结论摘要

**1. GDI 做「首帧」是合格的，而且已有的结论成立。**
`gdi_gdi`（用 GDI 画、用 GDI 清）内部 56.02 ms（p50），其中建窗 20.87 + 可见 9.80 + 画字 7.91 + 等合成 12.46。与第一阶段 `p1c_scanout` 的 54.37 ms 一致（差 1.65 ms，噪声内）。**GDI 完全可以承担 T1 的「先出像素」。**

**2. GDI+ 在文字上处处更差，且没有一处更好。**
| 指标 | GDI | GDI+ | 结论 |
|---|---:|---:|---|
| 首帧（各自最优组合） | **56.02** | 76.15 | GDI 快 20 ms |
| 单行文字绘制 | **7.91** | 29.72 | GDI 快 3.8× |
| 200 行批量重绘 | **16.76** | 5.43 | GDI+ 快 3.1×（唯一优势） |
| 按名解析等宽字体（冷启） | **0.02** | 29.16 | GDI 快 **1458×** |
| emoji 字形 | ✅ 能画 | ❌ **豆腐块** | 见图 |
| 平台 | 仅 Windows | 仅 Windows | 相同 |

**3. 「GDI+ 批量更快」这个唯一优势在本项目里不可用。**
GDI+ 的 5.43 ms/200 行来自它跳过了 `ETO_OPAQUE` 那样的整片覆盖，但代价是它**不支持 ClearType**，且**不能把字形分离出来做成 GPU 图集**（见 §4.3）。而 GDI 的 16.76 ms 里绝大部分不是文字光栅化，是 200 次 GDI 调用的固定开销——真实实现会用一次覆盖 + 只重绘脏行，成本落在 1–3 ms（`gdi_batch_opaque` 1.26 ms 是整片 1280×800 覆盖的代价）。

**4. 真正的否决理由不是性能，是 SPEC 的 NFR-5.4 与「滚动 8 ms」两条。**
- GDI/GDI+ 都是 **Windows-only**，与 SPEC NFR-5.4「预留 Linux/macOS 抽象层」直接冲突（macOS 无 GDI，Linux 只有 Wine 里的兼容实现）。
- GDI 的绘制是**同步写系统表面**，没有「一帧的三角形列表」这个概念，与 SPEC §7.2「滚动时平移已有纹理，只重绘新露出边条」的架构不兼容。它做得到脏矩形重绘，但做不到「平移纹理」。

**5. 建议的最终形态（推荐采纳）**
**GDI 保留为 T1 的首像素路径 + 无 GPU/远程桌面时的降级路径；主渲染仍是 D3D11；GDI+ 完全不引入。**

---

## 1. 两个方案的定位澄清

这一节是为了避免一个常见混淆：GDI 和 GDI+ 在 Windows 上是**两套独立实现**，不是同一个东西的新旧版本。

| 项 | GDI | GDI+ |
|---|---|---|
| 首次发布 | Windows 1.0（1985） | Windows XP（2001，独立 DLL `gdiplus.dll`） |
| 定位 | 设备上下文 API，应用程序画「线、矩形、位图、文字」 | 早期 .NET `System.Drawing` 的底层；抗锯齿 2D |
| 文字 API | `DrawTextW` / `ExtTextOutW` | `GdipDrawString` |
| 字体来源 | 系统 font-linking + fallback 表 | 自带的回退，但**不完整**（§4.2） |
| Windows 后续形态 | Win32/D3D 时代仍是**窗口内容与 DWM 重定向表面的默认路径** | 被 **Direct2D** 取代（D2D 官方定位就是 GDI+ 的继任者） |
| GPU 路径 | 无（Win7 起部分图元由 DWM/驱动加速，但对应用不可编程） | 无 |
| 状态 | 维护中，稳定 | 事实冻结，只修安全缺陷 |

> **一个必须说清的事实**：本报告测的 GDI **不是**「文本编辑器要不要用 GDI 画字」，而是「GDI 能不能在 D3D11 就绪前先出一帧、以及在无 GPU 环境下降级」。这两件事完全不同，下面的结论也分开给。

---

## 2. 实测：首帧

### 2.1 四条组合

「谁画文字」×「谁清屏」完全交叉，因为 GDI+ 的 `Graphics` 可以挂到 GDI 的 HDC 上，也可以自己带一块 32bpp 位图。**这是唯一能把「GDI+ 的文字开销」与「GDI+ 的合成开销」分开测的做法。**

| 组合 | 建窗 | 可见 | 清屏 | 画字 | 等 DWM | **到首帧提交** |
|---|---:|---:|---:|---:|---:|---:|
| **gdi_gdi** | 20.87 | 9.80 | 0.12 | **7.91** | 12.46 | **56.02** |
| gdi_gdiplus | 22.46 | 26.16 | 0.06 | 7.27 | 11.05 | 65.40 |
| gdiplus_gdi | 16.80 | 22.13 | 0.05 | **29.72** | 8.83 | 76.15 |
| gdiplus_gdiplus | 17.27 | 22.76 | 1.16 | 30.19 | 11.11 | 86.08 |

单位 ms，30 次 p50。min/max 见 [JSON](data/gdi-20261123_232029.json)。

### 2.2 三条读法

1. **只要 GDI+ 参与，首帧就多 20–30 ms**，且增加的部分几乎全在「画字」（7.91 → 29.72，+21.81）。
2. **`gdi_gdiplus` 的可见化是 26.16 ms，`gdiplus_gdi` 是 22.13 ms，`gdi_gdi` 是 9.80 ms。** 说明「先启用 GDI+」这个动作会**污染后续 GDI 调用的状态**（GDI+ 会改变 GDI 的文本渲染设置与 DPI 上下文）。这是 GDI+ 的一个已知副作用，也正是 §5 那条「不要在降级路径里用 GDI+」的依据。
3. **GDI+ 的启动成本本身很低**（`GdiplusStartup` 0.56–0.64 ms）——所以慢的不是它的初始化，是它的**文字路径**。

### 2.3 与第一阶段的一致性

| 来源 | GDI 到首帧提交 |
|---|---:|
| 第一阶段 `p1c_scanout` | 54.37 |
| 本阶段 `r1_gdi_gdi` | **56.02** |

差 1.65 ms，在本机 ±3 ms 噪声内，且方向一致（本轮多了一次「清屏」计时点）。**第一阶段的 GDI 地板结论成立，不需要修正。**

---

## 3. 实测：文字与批量绘制

### 3.1 冷启字体路径（这是最关键的一条）

| 操作 | GDI | GDI+ | 倍数 |
|---|---:|---:|---|
| 按名字创建等宽字体 | **0.02**（`CreateFontIndirectW`） | **29.16**（`GdipCreateFontFamilyFromName`） | **1458×** |

**为什么差这么多**：`CreateFontIndirectW` 只是把「我要 Consolas 15px」这个请求登记下来，**真正的字体解析延迟到第一次绘制**。而 `GdipCreateFontFamilyFromName` 必须当场解析并加载字体族。

这与 SPEC §7.1「**不枚举系统字体**，按名解析 1 个等宽字体 │ 省数十毫秒」那条措施**正面冲突**——GDI+ 的按名解析本身就要 29 ms，它把「省数十毫秒」这句话的收益吃掉了。

> 补充事实：本探针试图用 `GdipGetFontCollectionFamilyCount(0, …)` 枚举 GDI+ 的字体族，**在本机返回 0**（裸 FFI 下 collection 参数 0 不生效，要先自建 `InstalledFontCollection`）。所以「GDI+ 枚举要多久」这个数字**没测到**，只有「按名解析 29.16 ms」是可用的。这里是本报告的一个缺口，已在 §7 列为待办。

### 3.2 绘制

| 操作 | GDI | GDI+ |
|---|---:|---:|
| 单行混合文本（39 字）首次绘制 | **7.91 / 9.91**（帧内/独立） | **29.72 / 5.04** |
| 测一行的宽度 | **0.17**（`GetTextExtentPoint32W`） | 未测（`GetPathWorldBounds` 未计入） |
| 200 行逐行重绘 | 16.76（`ExtTextOutW`×200） | **5.43**（`DrawString`×200） |
| 200 行一次 `DrawText` 多行 | **25.67** | — |
| 整片 1280×800 覆盖（`ETO_OPAQUE`） | **1.26** | — |

**两处需要说明的反常**：

1. **GDI+「首次 29.72、独立 5.04」不一致。** 帧内那次是**冷进程**里第一次 `DrawString`（要先解析字体族、建字形缓存）；独立那次之前已经创建过字体族。所以 **5.04 是热值，29.72 才是冷值**。首帧要付的是 29.72。
2. **GDI 的 `DrawText` 多行（25.67）比逐行 `ExtTextOut`（16.76）慢。** 这是反直觉的：一次调用应该是省开销的。原因在 `DrawText` 的文本服务路径——它为了支持多行排版会走**更完整的 Uniscribe 分析流程**，而 `ExtTextOutW` 是无脑输出。**这条对实现有直接价值：滚动重绘应当用 `ExtTextOutW`，不要用 `DrawText`。**

### 3.3 换算到 SPEC 的滚动目标（≤ 8 ms）

| 做法 | 200 行成本 | 是否满足 ≤ 8 ms |
|---|---:|---|
| GDI `ExtTextOutW` × 200 行 | 16.76 | ❌ |
| GDI 整片 `ETO_OPAQUE` + 逐行 | 1.26 + 16.76 | ❌ |
| **GDI 整片覆盖 + 只重绘脏行（假设 3 行）** | **1.26 + 0.25 ≈ 1.5** | ✅ |
| GDI+ `DrawString` × 200 行 | 5.43 | ✅ 但在热态下测的，冷进程会高得多 |
| D3D11（第一阶段目标） | 未测滚动，按 SPEC §7.2 | 设计目标 |

**结论：GDI 能满足 8 ms，但前提是严格实现脏矩形，不能整屏重绘文字。** 这与 SPEC §7.2「脏矩形：一次按键只重绘 1–3 行」的设计一致，说明 **SPEC 的滚动设计与 GDI 是兼容的**。

但 GDI 做不到 SPEC §7.2 的另一句「**滚动时平移已有纹理，只重绘新露出边条**」——GDI 没有可编程纹理，滚动必须重画所有可见行。按 `ExtTextOutW` 每行 0.084 ms 计，50 行 = 4.2 ms，**勉强在 8 ms 内，但没有余量**，且这是「一行 40 字符」的乐观值。

---

## 4. 能力边界（数字测不出、但决定成败）

### 4.1 字体回退：GDI 胜

GDI 有 **font linking**（按注册表的视觉兼容族链）+ **font fallback**（系统回退表）两层机制。GDI+ 有回退，但**覆盖面明显更窄**。

见 [data/coverage/gdi.png](data/coverage/gdi.png) 与 [data/coverage/gdiplus.png](data/coverage/gdiplus.png)，同一句六行文本：

| 行 | GDI | GDI+ |
|---|---|---|
| ASCII | ✅ | ✅ |
| 汉字 / 假名 / 生僻字 | ✅ 回退到雅黑 | ✅ 回退到雅黑 |
| **`😀`** | ✅ **彩色 emoji** | ❌ **豆腐块** |
| `❌ ★ ✓ →` | ✅ | ✅ |

裁剪对照见 [emoji-row-gdi.png](data/coverage/emoji-row-gdi.png) 与 [emoji-row-gdiplus.png](data/coverage/emoji-row-gdiplus.png)。

> 这条与 [LEFTOVERS.md](LEFTOVERS.md) 未完成项 3「emoji/彩色字形路径」直接相关：**GDI 会让这个未完成项自动消失**——它把彩色 emoji 渲染交给系统，不需要我方实现 COLR/CBDT。这是 GDI 路线一个被低估的实际收益。

### 4.2 ClearType

- **GDI：支持**（`CLEARTYPE_QUALITY`，本探针所有 GDI 绘制都用的这个），条件是画到**与显示设备匹配的 HDC**。
- **GDI+：需要注意**。GDI+ 提供 `TextRenderingHintClearTypeGridFit`，但按 [Avalonia 引入 Skia LCD 渲染的那个提交](https://github.com/AvaloniaUI/Avalonia/commit/f8634108a35506f814dd8369651519781fa41411) 与 [Terminal AtlasEngine 强制灰度 AA 的说明](https://github.com/microsoft/terminal/commit/646edc7f8f112ea96c6706e230887fcddce5c983) 这两处记录，把文字画进中间位图/纹理时 ClearType（依赖子像素顺序与 alpha 通道）会失效。**本报告没有直接测「GDI+ 画到 32bpp DIB 时 ClearType 是否生效」**——探针用的 `TextRenderingHintAntiAliasGridFit`，即灰度抗锯齿。这一条应视为**沿用既有生态经验，而非本机实测**。

**对编辑器的意义**：文本编辑器的主要视觉内容是等宽文字，ClearType 与灰度抗锯齿的差别肉眼可见。GDI 在「直接画到窗口」时能拿到 ClearType（这是本探针 `r1_*` 首帧的实际条件）；但一旦为了缓存而先画进 DIB，它和 GDI+ 一样只剩灰度——**这一条不影响首帧结论，但影响「用位图缓存整屏」的设计**，需要单独验证（§7-4）。

### 4.3 能否把字形分离出来（GDI → D3D 的通道）

这是「GDI 起步、D3D 接管」这个分层策略能否成立的**唯一技术前提**：如果 GDI 只能往窗口里画，那 D3D 接管时无法复用任何东西。

| 能力 | GDI | GDI+ |
|---|---|---|
| 取单个字形的灰度位图 | ✅ `GetGlyphOutlineW(GGO_GRAY8_BITMAP)`，`世` 字 **240 字节 / 0.12 ms** | ❌ 无对应 API（`GraphicsPath` → 路径点 2034 个，但**没有现成的抗锯齿位图**） |
| 取字形轮廓 | ✅ `GGO_NATIVE`，**508 字节 / 0.05 ms** | ✅ `GdipGetPathPoints`（2034 点） |
| 自己合成到图集 | ✅（就是上面两步） | ⚠️ 要自己把 2034 个路径点三角化/填充，等于自己写一个光栅化器 |

**结论**：GDI 能把字形取出来自己做图集，**GDI+ 不能**（它的抗锯齿是内部的、不可见的）。所以若真要走「CPU 光栅化 + GPU 合成」这条路，**应当用 GDI 的 `GetGlyphOutlineW` 而不是 GDI+**。

但要注意代价：`GetGlyphOutlineW` 取的是**未命中几何**的字形，与「GDI 直接画出来的效果」不完全一致（hinting 与 ClearType 都不经过它）。用它建图集，视觉上会与 §4.1 的截图不同。

---

## 5. 否决理由汇总

| # | 理由 | 依据 | 严重度 |
|---|---|---|---|
| 1 | **Windows-only** | GDI 与 GDI+ 都只在 Windows 存在（Linux 只有 Wine 的兼容层，macOS 完全没有） | **与 SPEC NFR-5.4 直接冲突** |
| 2 | **GDI+ 处处更差，无一处更好** | 首帧 −20 ms、画字 −3.8×、冷启字体 −1458×、emoji 缺失 | 高 |
| 3 | **GDI 没有可编程纹理，滚动要全量重画** | `ExtTextOutW` 50 行 ≈ 4.2 ms，在 8 ms 预算内但无余量 | 中（可接受，但 §7.2 要写清楚） |
| 4 | **GDI+ 会污染 GDI 的渲染状态** | 见 §2.2 第 2 条：先启 GDI+ 后 GDI 的可见化从 9.80 → 26.16 ms | 中 |
| 5 | **GDI 的字形提取与直接绘制效果不一致** | `GetGlyphOutlineW` 不经过 hinting/ClearType | 低（建图集时需另行校准） |
| 6 | 依赖已冻结的 API | GDI+ 被 D2D 取代；GDI 本身也在维护态 | 低 |

---

## 6. 建议

### 6.1 采用（推荐）

```
T1 首像素（≤ 60 ms）  →  GDI：FillRect 纯色 + 一行文字，实测 56.02 ms
T1.5 降级（无 GPU / 远程桌面 / 驱动异常）  →  GDI 继续画，不引入 GDI+
T2 可交互（≤ 120 ms）  →  WARP 渲染（已有 53.23 ms 数据）
T3 图形就绪（≤ 250 ms）  →  D3D11 硬件设备就绪后接管
```

**一个必须遵守的实现约束**：GDI 与 flip-model 交换链**不能同时用于同一个 HWND**（[Microsoft flip-model 文档](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model) 明列「不得与 GDI 混写同一 HWND」）。所以「GDI 先画、D3D 后接管」在同一 HWND 上**技术上是禁止的**。

**可行的两种做法**：

| 做法 | 优点 | 代价 |
|---|---|---|
| **A. GDI 只画一次，然后彻底让位** | 用户见到像素最早 | 那一帧之后到 WARP 接管之间会有一帧"静止"（约 0–50 ms），需要接受 |
| **B. 子窗口分层**：GDI 画在一个子 HWND 上，D3D 交换链挂在另一个子 HWND，切换时销毁 GDI 子窗口 | 无静止帧 | 多一层窗口管理与 DPI 处理 |

本报告**建议 A**，理由是：静止帧只有几十毫秒，且 [LEFTOVERS §2](LEFTOVERS.md) 已证明 WARP 首帧只要 53.23 ms，用户感知不到"卡住"。

### 6.2 否决 GDI+

三条独立理由（任一条成立即可否决）：
1. 首帧慢 20 ms、画字慢 3.8×、冷启字体慢 1458×；
2. `😀` 画不出来；
3. 它带来的唯一优势（批量 `DrawString` 快）在真实编辑器里不需要——真实编辑器用脏矩形，不用整屏重绘 200 行。

---

## 7. 本轮引入的待验证项

| # | 待验 | 为什么 |
|---|---|---|
| 1 | **GDI+ 枚举系统字体的真实成本** | 本轮的 `GdipGetFontCollectionFamilyCount(0, …)` 返回 0，数字缺失。需先 `GdipNewInstalledFontCollection` 再枚举 |
| 2 | **GDI 与 D3D11 同 HWND 互斥的实测确认** | 文档明列禁止，但本机没有实测。做法：GDI 画完后建 flip 链，看是否 `Present` 失败或画面异常 |
| 3 | **滚动 50 行的真实成本** | 本轮只测了 200 行固定文本。需要真实行内容 + 真实行高 |
| 4 | **字图集方案的视觉一致性** | `GetGlyphOutlineW` 的灰度字形 vs GDI 直接绘制，需要肉眼比对；同时确认「整屏 DIB 缓存」是否还能拿到 ClearType |
| 5 | **远程桌面 / 无 GPU 场景下的 GDI 成本** | 本轮所有数字都是有 GPU 的本机。RDP 下 GDI 会走完全不同的路径 |

---

## 8. 本轮踩的坑

记下来免得下一个人重数一遍：

1. **`GdipIsAvailable` 不存在。** 我按 .NET `Image.FromFile` 的印象写了一个，链接报 `LNK2019`；用 `dumpbin /exports` 查系统 `gdiplus.dll`（10.0.26100.9974）的 **650 个导出**，里面没有它。公开 API 是 `GdipCreateBitmapFromFile`。
2. **`GdipGetPathPointCount` 也不存在**，正确的是 `GdipGetPointCount`。这个名字极容易记混。
3. **`GdipGetImageGraphicsContext` 不在 `gdiplus.lib` 的导入库里**（虽然 `gdiplus.dll` 有导出 275 号）。要用 `LoadLibraryW` + `GetProcAddress`，同 Q5 那条教训。
4. **`GdipCreateBitmapFromScan0(..., scan0 = NULL, ...)` 返回 status=2（InvalidParameter）。** GDI+ 不接受没有后备存储的位图，必须先建 32bpp DIB 再把像素指针传进去。
5. **`PixelFormat32bppPARGB` 的正确值是 `0x000E200B`**，不是 `0x000E200E`。取值必须查 `gdipluspixelformats.h`，不能靠位运算推。
6. **`IDWriteFactory` 的 IID 是 `b859ee5a-d838-4b5b-a2e8-1adc7d93db48`**（来自 `dwrite.h`）。第一轮写成 `b859ee63-9d1f-4716-…` 那个不存在的 GUID，`DWriteCreateFactory` 返回 `E_NOINTERFACE 0x80004002`。
7. **`IDWriteFactory` 的 `CreateTextFormat` 在 vtable 是第 15 项**（IUnknown 3 项 + 12 个方法之后），不是第 3 项。`CreateTextLayout` 是第 18 项。**必须从 `dwrite.h` 逐个枚举 `STDMETHOD` 得到，不能凭记忆。**
8. **`CreateTextFormat` 是 8 个参数**，不是 9 个。多写一个参数会让后续参数错位，返回 `E_INVALIDARG 0x80070057`——与 Q4 那次 `D3D11CreateDevice` 少写参数是同一类错误。
9. **`STDMETHOD_` 与 `STDMETHOD` 都要数。** 第一次枚举时只匹配了 `STDMETHOD(`，漏掉了所有返回简单类型的 getter（`GetMetrics`、`GetIncrementalTabStop` 等），导致槽号算错。
