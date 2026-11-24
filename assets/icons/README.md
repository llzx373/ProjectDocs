# ProjectDocs 图标集

多色彩拟物风格的**一整套**图标：工具栏按钮图标、应用图标、文件关联图标。
全部由本目录的 Python 脚本**从矢量几何渲染**（不是手绘位图，也不是从大图缩小），
所以每个尺寸都是单独渲染的，16 px 不糊、256 px 不糊。

**设计基准：[Apple Human Interface Guidelines — App icons][hig]**，几何与深度规则
按官方数值换算（见 §3.1）。工具栏图标遵循 [SF Symbols][sf] 的分层与台阶色思路。

[hig]: https://developer.apple.com/design/human-interface-guidelines/app-icons
[sf]: https://developer.apple.com/design/human-interface-guidelines/sf-symbols

![图标总览](preview/sheet-toolbar-48.png)

---

## 1. 产物

| 路径 | 内容 | 数量 |
|---|---|---|
| `toolbar/<name>-16.png` | 工具栏 @1x 的**小尺寸变体**（菜单、树、tab） | 37 |
| `toolbar/<name>-24.png` | 工具栏 @1x（96 DPI） | 37 |
| `toolbar/<name>-48.png` | 工具栏 @2x（192 DPI / 200% 缩放） | 37 |
| `toolbar/<name>-24-light.png` 等 | **浅色工具栏变体**（仅 14 个"白笔画压深底"的图标需要） | 42 |
| `toolbar/<name>.svg` | 矢量版（与 PNG 同一份几何） | 37 |
| `app/app-{16,20,24,32,40,48,64,128,256}.png` | 应用图标各尺寸 | 9 |
| `app/app.ico` | 应用图标（多分辨率，9 个尺寸） | 1 |
| `app/app.svg` | 应用图标矢量 | 1 |
| `doc/file-{16,24,32,48,64,128,256}.png` | 文件关联图标 | 7 |
| `doc/projectdocs.ico` | 文件关联图标（多分辨率，9 个尺寸） | 1 |
| `doc/file.svg` | 文件关联图标矢量 | 1 |
| `manifest.json` | 清单：名称 / 中文名 / 分组 / 每个文件的 sha256 前 8 位 | — |
| `preview/sheet-*.png` | 人工验收拼版（**不参与构建**） | — |

> `manifest.json` 里的哈希是**防手工改图**用的：改了 PNG 却忘了重新导出，
> `check.py` 会报"哈希不符"。要改图请改 `src/glyphs.py` 再重跑导出。

## 2. 图标清单（37 个）

| 分组 | 图标 | 说明 |
|---|---|---|
| 文件 | `new` `open` `save` `close` | 新建（白纸+绿+）、打开（黄文件夹）、保存（绿软盘）、关闭（灰纸+红✕） |
| 编辑 | `undo` `redo` `cut` `copy` `paste` | 撤销/重做（蓝弧箭头）、剪切（钢剪刀）、复制（双纸）、粘贴（木写字板） |
| 搜索 | `find` `find-next` `replace` `goto-line` | 查找（放大镜）、查找下一个（镜+下箭头）、替换（黄/蓝平行双箭头）、跳转到行（#+行号槽） |
| | `regex` `match-case` `word-case` `search-scope` | 正则（紫底星号+点）、全词匹配（绿边界墙夹词）、大小写（Aa 拨动开关）、范围内搜索（镜中选区括号） |
| 格式 | `bold` `italic` `word-wrap` | 粗体（钢底粗 B）、斜体（紫底斜笔画）、自动换行（三行+绿折返） |
| | `line-ending` `encoding` | 换行符（纸带+回车箭头）、编码（金引脚芯片+A） |
| 视图 | `sidebar` `split-view` `zoom-in` `zoom-out` | 侧栏、分屏、放大/缩小（紫放大镜 ±） |
| | `preview` `outline` `theme` `collapse` `expand` | 预览（眼）、大纲（缩进条目）、主题（半日半夜圆盘）、折叠/展开 |
| 后台任务 | `index-scan` `cancel` `progress` | 建索引（表盘+进度弧+橙指针）、取消（红八角键）、进度（凹槽+绿段+橙游标） |
| 外部工具 | `terminal` `readonly` `wrap-arrow` | 终端（玻璃屏绿提示符）、只读（金挂锁扣纸角）、重排（蓝纸带折返） |

## 3. 设计规则

### 3.1 几何严格按 Apple HIG 换算

真机规格是「1024 画布里的 832 二次方角块」。本画布 501 单位，按比例换算：

| 项 | Apple 规格（1024） | 本画布（501） | 实现 |
|---|---|---|---|
| 底板边长 | 832 / 1024 = **0.8125** | 407.06 | `paint.TILE` |
| 角半径 | 185 / 832 = **0.2224** | 90.48 | `paint.TILE_R` |
| 角形状 | **五次超椭圆**（n≈5，C∞） | 同 | `Canvas.squircle()` |
| 主符号 | 480 / 1024 = **0.4688** | 234.9 | `glyph_app.S` |
| 投影 | 5–10%，偏移 1–2% | 10%，3–7 单位 | `drop()` 的 alpha |
| 顶侧高光 | 白 15–25%，渐隐 | 22% | `gloss()` |
| 外环 | 白 15–25%，宽 1–2% | 55% 白 × 2.4 单位 | `squircle()` 双层 |

> **「角」是这一轮最大的改动。** 上一版用圆弧圆角矩形，弧→直边的接点只有 C¹ 连续，
> 和系统 squircle 并排放会看到一道细折痕。现在用
> `r = (|x/a|ⁿ + |y/a|ⁿ)^(1/n)`（n=5）算遮罩，曲率处处连续 ——
> 这就是 Apple 图标和"手搓圆角矩形"最本质的区别。
> `check.py` 会断言 `app-256` 的板块比例落在 0.8125±0.02。

### 3.2 颜色：Apple 系统色调色板

上一版用自定义色（`#2F7BD9` / `#2ECC71` …），单看没问题，放在一起却有
"三个不同设计师"的味道 —— 饱和度和明度不在同一档位。现在**全部换成
HIG 列出的系统色**，它们经过同一套对比度与色彩管理校准，混用天然协调：

| 色 | 值 | 语义 | 出现在 |
|---|---|---|---|
| System Blue | `#007AFF` | 主操作、文件结构、导航 | 撤销/重做、侧栏、分屏、跳转到行 |
| System Green | `#34C759` | 成功、保存、已检查 | 保存、新建徽章、全词匹配边界、自动换行 |
| System Red | `#FF3B30` | 破坏性、错误、停止 | 关闭、取消 |
| System Orange | `#FF9500` | 注意、进行中、当前焦点 | 建索引指针、进度游标、书签、剪刀轴钉 |
| System Purple | `#AF52DE` | 变换、视图 | 放大/缩小、正则、大小写、范围内搜索 |
| System Yellow | `#FFCC00` | 数据、替换、收藏 | 替换、全词、只读锁 |
| System Gray | `#8E8E93` | 工具、中性器件 | 放大镜环、剪刀、写字板、终端 |

语义在应用图标、文件关联图标、工具栏之间是**一致的**：蓝永远是"品牌/结构"，
橙永远是"正在进行/当前位置"。

### 3.3 材质签名

所有"有厚度"的物件都走 `Canvas.solid()`：
**地面投影 → 竖直渐变 → 顶侧玻璃反光（`gloss`）→ 底侧内阴影（`shade`）**。

三个细节决定了它"像拟物"而不是"像扁平色块"：

1. **反光必须靠 alpha 渐隐**，不能是一块半透明白色矩形 ——
   后者在 256 px 下白板感极强（见 `paint.py::vgrad` 的注释）。
2. **渐变在线性光里插值**，不在 sRGB 里插值，否则中段会发灰。
3. **光一律从上方来**：所有 `gloss` 都在物件上半部，所有 `shade` 都在下半部。

### 3.4 亮/暗两种外观（Apple 的 appearance 要求）

本套是**深色主题优先**（编辑器主界面 `#1E1E1E`），14 个图标的白色笔画在
浅色工具栏（`#F6F6F6`）上只有 **1.08:1** 对比度 —— 等于消失（Apple 要求 ≥3:1）。

`src/variants.py` 对这批图标生成 `<name>-<size>-light.png`：**几何不变，只换颜色**，
把浅色笔画换成同色相深色。所以两版是同一个图标，不是两个图标。

> 这里踩过一个坑并修掉了：首版把「镜圈 `#C98BEF`」和「镜片玻璃 `#F7F0FF`」
> 映射到同一个深紫，放大镜整个变成实心紫色 —— 对比度上去了，图标却没了。
> 浅色映射**必须逐个图标看过**，同色相的不同明度不能合并。

### 3.5 画布与安全区

- 坐标系固定 **501 × 501 单位**，正中心 `(250.5, 250.5)` 是整数像素中心；
  501 是 16/24/32/48/64/128/256 的公倍数，图标边缘不落在半像素上。
- 四角必须完全透明（`check.py` 断言）。
- 16 px 下最细笔画 ≥ 20 单位（≈ 0.64 px），再细就断。

### 3.6 小尺寸是单独画的，不是缩出来的

| 图标 | 小尺寸处理 |
|---|---|
| `app`（≤20 px） | 去掉叠纸、格线、纸页描边，只留"纸 + 书签 + 光标" |
| `doc`（≤20 px） | 去掉折叠角，格线从 4 条减到 2 条并加粗 |
| 工具栏（16 px） | 同一几何，超采样倍数提到 6（`raster` 按 size 自动选） |

## 4. 重新生成

```powershell
# 依赖：Pillow + numpy（本仓库的开发环境已包含）
python assets/icons/src/export.py            # 全量导出 PNG/SVG/ICO + manifest
python assets/icons/src/export.py --only save find   # 只重出指定图标（调试）
python assets/icons/src/preview.py           # 重出人工验收拼版
python assets/icons/src/check.py             # 自检（1733 项断言）
```

`check.py` 检查：产物齐全、PNG 尺寸与文件名一致、四角透明、中心非空、
包围盒不越界、缩到 16 px 后的覆盖率在 6%–95%、ICO 含 9 个尺寸、
manifest 哈希与磁盘一致，以及 **HIG 几何合规**（`app-256` 的板块比例落在
0.8125±0.02、四角确实被超椭圆切掉）。**改完图一定要跑它。**

## 5. 在 Rust 外壳里接入

### 5.1 应用图标（窗口 + 任务栏）

`crates/platform/src/win32.rs::WindowClass::register` 现在是

```rust
hIcon: Default::default(),      // ← 窗口/任务栏显示系统默认图标
```

要接上本套图标，**不需要新增任何依赖**：
`crates/platform/Cargo.toml` 已经启用了 `Win32_UI_WindowsAndMessaging`
（`LoadIconW` / `LoadImageW` / `HICON` 都在这个 feature 里），
`hinstance()` 也已在 `win32.rs:539` 实现。

推荐路径（改动最小、且满足 NFR-5.2「单二进制分发，资源可内嵌」）：
**把 `app.ico` 编进 `.rc` 资源**，用资源 ID 取图标。

1. 新建 `crates/platform/build.rs`（`[build-dependencies] winres = "0.1"`，
   纯 Rust，不违反 NFR-4.1）：

   ```rust
   // build.rs
   fn main() {
       #[cfg(windows)]
       {
           let mut res = winres::WindowsResource::new();
           res.set_icon("../../assets/icons/app/app.ico");
           res.compile().expect("compile .rc");
       }
   }
   ```

2. 注册窗口类前取图标（`winres` 会把该图标编为**资源 ID 1**）：

   ```rust
   use windows::Win32::UI::WindowsAndMessaging::{LoadIconW, HICON};

   // SAFETY: ID 1 是本 crate 的 .rc 编进去的图标资源；hinstance 是当前模块句柄。
   let icon: HICON = unsafe { LoadIconW(Some(hinstance()), windows::core::PCWSTR(1 as _)) }
       .unwrap_or_default();

   let class = WNDCLASSW {
       hIcon: icon,          // ← 唯一的改动
       ..
   };
   ```

> `LoadIconW` 只读资源、不涉及枚举，与 `register()` 里现有的
> `LoadCursorW(IDC_ARROW)` 是同一种"取预置资源"的用法，不触碰 SPEC §7.1 的启动约束。
>
> **不要用 `LoadImageW` + 内存里的 `.ico` 字节**：`LoadImageW` 只接受文件路径或资源 ID，
> 吃不了内存缓冲。真要"从 `include_bytes!` 加载"，得用 `CreateIconFromResourceEx`
> 逐帧解析 ICO 目录 —— 那是可以做的，但多一层代码，收益只是"不写 `.rc`"。
> 若将来要走这条路（例如资源全部内嵌、不要 `.rc`），建议另开一个任务做，
> 并为此写测试断言"`HICON` 非空"。

### 5.2 工具栏按钮

本项目的 UI 是 GDI 自绘（`crates/shell/src/view.rs`），没有现成的按钮控件。
图标到位后，最自然的一步是**先在工具栏上画出图标**：

```rust
// 目标尺寸：96 DPI 用 24 px，192 DPI 用 48 px（本套已按 @1x/@2x 准备好）
// GDI 的 DrawIconEx 需要 HICON；也可以把 PNG 解成 RGBA 后用 StretchDIBits。
```

三种接法的取舍：

| 方案 | 依赖 | 成本 | 适用 |
|---|---|---|---|
| PNG → `StretchDIBits` | 纯 Rust PNG 解码（`png` crate） | 每图标解码一次，缓存位图句柄 | **推荐**：与现有 GDI 绘制同一条路径 |
| SVG → 运行时矢量渲染 | `resvg` / `usvg`（纯 Rust） | 每次启动都要解析，冷启动预算敏感 | 只在要任意缩放时 |
| 每个尺寸一个 ICO → `HICON` | 无新增 | 要额外导出 24/48 两套 ICO | 图标数量少时 |

> **冷启动约束提醒**：NFR-1.1 要求冷启动 → 首帧 ≤ 80 ms，而工具栏图标是**首帧之后**
> 才需要的东西。无论选哪种方案，都应**在首屏提交后再加载图标**，不要把它放进打开路径。

### 5.3 文件关联（.txt / .md / .log / .pd）

图标文件已就绪（`doc/projectdocs.ico`）。注册表写入**不属于本次交付**
（它会改用户机器状态，且与 SPEC 的"零配置可用"NFR-3.1 有张力 —— 应由安装器做）。
若将来做安装器，需要的最小项：

```
HKCU\Software\Classes\ProjectDocs.Document
    (Default) = "ProjectDocs 文档"
    DefaultIcon\(Default) = "<安装目录>\projectdocs.ico"
HKCU\Software\Classes\.txt\OpenWithProgids
    ProjectDocs.Document = ""
```

`OpenWithProgids` 只是把本程序**加进"打开方式"列表**，不抢系统默认 —— 这样既让用户
在资源管理器里看到本套图标，又不违反"不擅自改默认程序"的常识。

## 6. 源码结构

| 文件 | 作用 |
|---|---|
| `src/paint.py` | 向量画布 + 超椭圆 + 超采样合成 + SVG 导出（**不含任何图标设计**）；HIG 常量在文件顶部 |
| `src/glyphs.py` | 37 个工具栏图标的几何 + `ICONS` 注册表 + Apple 系统色板 |
| `src/glyph_app.py` | 应用图标（超椭圆底板 + 纸 + 书签 + 光标），几何按 HIG 换算 |
| `src/glyph_doc.py` | 文件关联图标（裸纸页 + 同款书签 + 同款光标） |
| `src/variants.py` | 浅色外观变体（只换颜色，几何不变） |
| `src/export.py` | 导出入口（PNG / SVG / ICO / manifest） |
| `src/preview.py` | 人工验收拼版 |
| `src/check.py` | 自检（1733 项断言，可进 CI） |

## 7. 与 Apple 规范的对照与取舍

**已对齐**：超椭圆角（n≈5）、板块比例 0.8125、角半径 0.2224、主符号 0.4688、
投影 5–10%、高光 15–25%、外环 1–2%、系统色调色板、亮/暗两套外观、
小尺寸简化、无文字、单一正面视角、2–4 色上限。

**刻意不对齐的三处**（都是 Windows 桌面场景的取舍，不是遗漏）：

1. **保留圆角透明边界，而不是"填满画布由系统遮罩"**。
   HIG 要求 iOS/macOS 图标导出为**不带圆角的方形**，因为系统会自己套 squircle 遮罩。
   Windows 没有这个机制 —— `.ico` 的角就是最终的角。所以这里**直接画出超椭圆**，
   否则在资源管理器/任务栏上会是一个纯方块。
2. **保留多色，不做"单色模板"。** SF Symbols 的工具栏符号在系统里会随外观/强调色
   自动着色。本项目是自绘 GDI，没有这套系统着色，所以颜色必须烘焙进资源；
   代价是换主题要重新出图，收益是图标在任何 Windows 主题下都保持品牌可辨。
3. **没有做 Liquid Glass（macOS 26）的折射与镜面高光。**
   那需要实时环境采样 + 法线扰动，在 24–48 px 的 GDI 位图上无法表达，
   强行模拟只会得到一层脏灰。当前做到的是"玻璃质感的静态近似"
   （顶光、内阴影、细白环）。

**其余取舍**：

- **拟物程度**只做到"扁平 + 一层厚度"，没有环境光遮蔽或内发光 ——
  16 px 下那些会被抗锯齿抹平，反而让轮廓变脏。
- **`goto-line` / `match-case` / `line-ending`** 语义接近、形状都偏"线性"，
  是最容易混淆的一组；已用**颜色**（蓝 / 绿 / 橙）与**整体形状**（块 / 竖墙 / 折线）
  拉开距离，仍建议工具栏上相邻时加 tooltip。
- **图标不表达状态**（禁用、悬停、按下）。这些应由渲染层做（降透明度 / 加底色），
  而不是再出 148 个变体 —— 维护成本会失控。
- **浅色变体只覆盖 14 个确有问题的图标**，不是 37 个全出。其余图标
  （白纸/浅灰底板那批）在两种背景下本来就都清晰，多出一份只会增加字节数。
