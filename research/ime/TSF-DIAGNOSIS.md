# 输入法（TSF）诊断记录：豆包打不进字

> 这份文档记的是**实测过程**，不是推测。每条结论后面都跟着能重跑的命令或日志文件。
> 时间：2026-11-30；机器：Windows 11 / 200% DPI；豆包输入法 1.1.3.3；微软拼音（系统自带）。

## 1. 现象

切到**豆包输入法**后，拼音打不进编辑器正文（敲 `nihao` 什么都没有）；换成
**微软拼音**则正常。用户补充：豆包在**别的程序**里能正常打中文。

## 2. 关键实验：最小 TSF 宿主探针

判断「是不是我们这套宿主写错了」的唯一办法，是拿一个**与本编辑器无关**的宿主当参照物。
`crates/shell/src/bin/tsf_min.rs` 就是那个参照物：一个窗口 + 一段缓冲区 +
一百来行独立实现的 `ITextStoreACP`，照 MSDN 示例写，**不共用编辑器的任何代码**。

跑法（会自己抢前台、真发键、把结果写文件）：

```powershell
cargo build --release --bin tsf_min
pwsh -NoProfile -File research\gui-mode\ime-probe-tsf-min.ps1 [-Switches N]
```

`-Switches N` 是发键前按几次 `Win+Space`（切输入法）。

### 结果（同一台机器、同一个会话、同一个探针）

| 输入法 | 探针输出 | 探针日志里的关键行 | 证据文件 |
|---|---|---|---|
| **微软拼音** | `你好` | `OnUpdateComposition` → `OnEndComposition -> "你好"` | [`data/probe-ms-pinyin.txt`](data/probe-ms-pinyin.txt) / [`data/probe-ms-pinyin.log`](data/probe-ms-pinyin.log) |
| **豆包 1.1.3.3** | *（空）* | 只有 `GetStatus` / `GetSelection` / `GetText` / `GetTextExt` / `RequestLock`，**零写操作、无 `OnStartComposition`** | [`data/probe-doubao.txt`](data/probe-doubao.txt) / [`data/probe-doubao.log`](data/probe-doubao.log) |

**同一条探针、同一套代码，微软拼音把字送出来了、豆包没有。** 所以：

- 探针（= 最标准的宿主写法）**够用** —— 它不是「什么输入法都收不到」的空壳；
- 豆包在这个会话里**对任何 TSF 宿主都不送字**（编辑器那边是同一现象，见 §3）。

## 3. 编辑器侧的调用轨迹（`PDC_IME_LOG`）

豆包每按一键，编辑器收到的全部调用：

```text
tsf-store  GetStatus
tsf-call   GetActiveView
tsf-call   GetTextExt          ← 我们回答光标的屏幕矩形
tsf-store  RequestLock 0x3     ← 读锁，session=S_OK（×2）
（然后：没有任何写操作，没有 OnStartComposition，候选窗也没开）
```

对比微软拼音（同一条路）：`OnStartComposition` → 反复 `SetText`（`"n"`/`"ni"`/`"ni'h"`/…/
`"你好"`）→ `OnEndComposition` → 文档里出现「你好」。

## 4. 排除表（每条都实测过）

| 假设 | 怎么验的 | 结论 |
|---|---|---|
| 窗口不回答「光标在哪」（`WM_IME_REQUEST` / `IMR_QUERYCHARPOSITION`） | 加处理并观察日志 | **是真根因之一**，已修（原来一律回 0） |
| 窗口不是 TSF 应用 | 实现 `ITfThreadMgr`/`ITfDocumentMgr`/`ITfContext` + `ITextStoreACP` | 已实现；微软拼音因此从 CUAS 迁到 TSF 也正常 |
| 合成观察者没装上 | MSDN：`CreateContext` 时 TSF 直接查 `punk` | 已把 `ITfContextOwnerCompositionSink` 与存储放同一对象；手动 `AdviseSink` 会被判 `TS_E_NOOBJECT`（实测） |
| compartment（键盘开/关、中/英）没初值 | 写初值并读回 | 已写；实测系统值就是 `openclose=1`、`conversion=0x1`；`imm-status` 也显示 `open=true conversion=0x1` |
| 文档管理器没绑到窗口 | `ITfThreadMgr::AssociateFocus` | 已调用 |
| 输入法 profile 没被激活 | `ITfInputProcessorProfileMgr::GetActiveProfile` + `ActivateProfile(FORPROCESS)` | 实测**已激活**：`lang=0x0804 clsid=9D2B2E2B-… guid=2B4D4B3A-…` |
| 存储给的答案不对（空文档 / 状态位 / 坐标查询 / 文本矩形） | `PDC_TSF_VARIANT=seed｜static｜acp｜screen`（可叠加） | 四种换法对豆包**零影响**（一次写操作都没有） |
| `RequestLock` 协议错（会话错误从方法外抛） | 改成把会话结果走 `phrsession` 并记录 | 已修；`session=HRESULT(0x00000000)` |
| 上下文被 push 两次（栈里出现两份） | 去掉 `init` 里那次 push | 已修 |
| IMM32/CUAS 回退路径缺合成串处理 | 补 `WM_IME_STARTCOMPOSITION`/`COMPOSITION`/`ENDCOMPOSITION` + 上屏去重 | 已补；微软拼音在 `PDC_IME=imm` 下实测出「你好」（无重复） |
| **宿主写法有问题** | 最小宿主探针（§2） | **排除** —— 最小宿主同样拿不到豆包的字 |
| 没有 UI 元素管理器（现代输入法的候选界面靠它） | 改用 `ITfThreadMgr2::ActivateEx` 并记录 `ITfUIElementMgr` | **排除** —— 实测 `ActivateEx=true`、`UIElementMgr: 可用`，豆包仍零输出 |
| 本会话屏蔽命名管道，输入法连不上自己的 `ImeService` | 在子进程里真建管道服务端/客户端 | **排除** —— 管道可用 |
| 豆包的 `ImeService` 崩了 | 读 `%APPDATA%\DoubaoIME\log\crash_server.log` | 11-21 崩过一次（`0xE06D7363`），但**今天仍在写日志**，服务是活的 |
| 进程完整性级别太低（UIPI 拦住输入法） | `whoami /groups` 看 Mandatory Label | **排除** —— `Medium`，与普通用户进程相同 |
| 输入法按**进程名**决定兼容模式（未知 exe 走坏的那条） | 把编辑器复制成 `notepad.exe` / `chrome.exe` / `WeChat.exe` 再跑 | **排除** —— 三个名字都是零输出 |

## 5. 现在能确定的结论

1. 编辑器这一侧的 TSF 宿主是**完整的、被验证过的**：微软拼音在 TSF 路径与 IMM32 路径
   都能出字；最小宿主探针对照同样通过。
2. 豆包在**本会话**里对任何 TSF 宿主都不送合成串：它要了锁、问了光标位置、之后就停，
   `tsf-oime.dll` / `tsf-oime-core.dll` 确实加载在进程里。
3. 用户报告豆包在别的程序里正常 —— 这条与 (2) 并不矛盾：本会话是自动化/沙箱会话
   （同一台机器上记事本窗口都起不来、WinForms 编辑框连纯 ASCII 都收不到），
   输入法链路本身可能不完整。

## 6. 下一步要什么证据

在**用户的桌面会话**里跑一次（两条都便宜）：

```powershell
# ① 编辑器：**不用设任何环境变量**，日志默认就写
.\editor.exe 你的文件.txt        # 切豆包 → nihao + 空格 → Ctrl+S → 关窗
notepad "$env:LOCALAPPDATA\ProjectDocs\log\ime.log"   # ← 要发回来的就是这个文件

# ② 最小宿主探针（30 秒，更轻）
pwsh -NoProfile -File research\gui-mode\ime-probe-tsf-min.ps1
```

> 之前这里写的是 `$env:PDC_IME_LOG = "$env:TEMP\ime1.log"`。实测**用户照做却拿到空文件**
> —— 少一步（双击启动、变量设在另一个窗口）就是空的。现在默认写
> `%LOCALAPPDATA%\ProjectDocs\log\ime.log`，第一行就是这条路径，`PDC_IME_LOG=off` 才关。

判据：

- ① 能出「你好」→ 修复生效，收尾；
- ① 不出、② 出 → 编辑器里多出来的东西（绘制/状态/窗口样式）挡住了，沿这条线查；
- ①② 都不出 → 该机器的豆包对任何 TSF 宿主都不送字（与本编辑器无关），
  建议重装/更新豆包；`tsf_min.exe` 的日志足以证明「宿主这边该做的都做了」。

## 7. 诊断开关一览（都不在 `--help` 里）

| 变量 | 作用 |
|---|---|
| （默认就开着）`%LOCALAPPDATA%\ProjectDocs\log\ime.log` | 输入法全链路日志：`WM_IME_*`（含 `IMR_*`/`IMN_*` 名字）、`imm-status`、`tsf-call`、`tsf-store`、`tsf` 的 `OnStart/OnEndComposition`、模块表、活动输入法 |
| `PDC_IME=imm` | 不建 TSF 会话，走 IMM32/CUAS 老路（那条路同样处理合成串） |
| `PDC_TSF_VARIANT=seed,static,acp,screen` | 把存储的几个答案换口径，用来定位「输入法在意哪个答案」 |
