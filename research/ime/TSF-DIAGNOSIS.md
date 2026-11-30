# 输入法（TSF）诊断记录：豆包打不进字

> 这份文档记的是**实测过程**，不是推测。每条结论后面都跟着能重跑的命令或日志文件。
> 时间：2026-11-30；机器：Windows 11 / 200% DPI；豆包输入法 1.1.3.3；微软拼音（系统自带）。
>
> **后续修正（原生 IMM + 路径对照）**：本文早期把故障归因于豆包/会话，证据不足。
> 同一个 `editor.exe` 在普通源码目录中，TSF 与 IMM 都能输入；在 `target\\release`、
> `dist`、`out`、`.pdc-tmp` 中则没有合成。关键变量是**可执行文件路径**，不是窗口代码或进程名。
> 详见 §8。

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
| 输入法按**进程名**决定兼容模式 | 早期把编辑器复制成 `notepad.exe` / `chrome.exe` / `WeChat.exe` 再跑 | **原结论作废** —— 副本位于 `.pdc-tmp`，与故障路径重合；后来同目录改名 `editor2.exe` 能正常输入 |

## 5. 阶段性结论（已被 §8 修订）

早期的最小探针和编辑器实验都在 `target` / `.pdc-tmp` 等故障路径中进行，因此只能证明
“豆包在这些路径中没有启动合成”，不能推出“豆包对任何 TSF 宿主都不送字”，也不能推出
“宿主写法已经完整排除”。§8 的原生 IMM 和路径对照推翻了这三条早期结论。

## 6. 复现与验收路径

```powershell
# 原生 IMM 探针（MSVC 2022/2026）
pwsh -NoProfile -File research\gui-mode\probes\imm_msg\build.ps1
pwsh -NoProfile -File research\gui-mode\ime-probe-tsf-min.ps1 `
  -Probe research\gui-mode\probes\imm_msg\imm_msg.exe `
  -Out .pdc-tmp\ime\native-imm.txt

# 真正的 ProjectDocs，放入普通源码目录后做 TSF / IMM 对照
pwsh -NoProfile -File research\gui-mode\drive-keys.ps1 `
  -Exe <普通目录>\editor.exe -File <测试文件> -Mode input
```

验收必须同时记录**可执行文件全路径**。`target` / `dist` / 临时目录中的失败不能单独作为
修改 TSF 协议的依据，详见 §8。

## 7. 诊断开关一览（都不在 `--help` 里）

| 变量 | 作用 |
|---|---|
| （默认就开着）`%LOCALAPPDATA%\ProjectDocs\log\ime.log` | 输入法全链路日志：`WM_IME_*`（含 `IMR_*`/`IMN_*` 名字）、`imm-status`、`tsf-call`、`tsf-store`、`tsf` 的 `OnStart/OnEndComposition`、模块表、活动输入法 |
| `PDC_IME=imm` | 不建 TSF 会话，走 IMM32/CUAS 老路（那条路同样处理合成串） |
| `PDC_TSF_VARIANT=seed,static,acp,screen` | 把存储的几个答案换口径，用来定位「输入法在意哪个答案」 |

## 8. 原生 IMM 与可执行路径对照（决定性证据）

新增独立 C++ 探针 `research/gui-mode/probes/imm_msg`：只走 IMM32，不创建任何 TSF 对象。
它记录 `WM_IME_*`、`IMR_QUERYCHARPOSITION`、合成串和最终文本，使用与旧脚本相同的
`SendInput` 发键方式。构建：

```powershell
pwsh -NoProfile -File research\gui-mode\probes\imm_msg\build.ps1
pwsh -NoProfile -File research\gui-mode\ime-probe-tsf-min.ps1 `
  -Probe research\gui-mode\probes\imm_msg\imm_msg.exe `
  -Out .pdc-tmp\ime\native-imm.txt
```

原生探针在普通源码目录中成功：`WM_IME_STARTCOMPOSITION` → `GCS_COMPSTR` 逐键更新
→ `GCS_RESULTSTR("你好")` → `WM_IME_ENDCOMPOSITION`。随后把**真正的 ProjectDocs**
复制到 `research/gui-mode/probes/imm_msg_copy/editor.exe`：

- `PDC_IME=imm`：输出“你好”；
- 默认 TSF：出现 `OnStartComposition`、逐键 `SetText` 和 `OnEndComposition`，同样输出“你好”。

因此 ProjectDocs 的输入代码能够工作，早期关于“自研宿主写法导致必然失败”的判断不成立。

### 路径对照

| 可执行文件 | 所在目录 | 豆包结果 |
|---|---|---|
| 原生 C++ 探针 | `research/gui-mode/probes/imm_msg` | 成功 |
| 原生探针改名为 `editor2.exe` | 同上 | 成功 |
| 原生探针 | `research/gui-mode/probes/other` | 成功 |
| 真正的 ProjectDocs（IMM 与 TSF） | `research/gui-mode/probes/imm_msg_copy` | 成功 |
| 同一原生二进制 | `target/release`、`target/native` | 无合成、零写入 |
| 同一原生二进制 | `dist/...`、`dist/native` | 无合成、零写入 |
| 同一原生二进制 | `out/imm_msg.exe`、`out/a/b/c/imm_msg.exe` | 无合成、零写入 |
| 同一原生二进制 | `.pdc-tmp/...` | 无合成、零写入 |

进程名、目录深度、DPI、窗口样式、`WS_POPUP`、运行期子类化、初始离屏坐标、
`CFS_POINT`/`CFS_FORCE_POSITION`、重复定位、原生 caret 和 `VK_PROCESSKEY` 的默认处理，
都在原生探针里逐项做过对照，均不能单独解释失败。

**当前结论**：豆包对可执行文件所在路径存在差异化行为。具体规则需要豆包厂商确认；
不要把 `target` / `dist` / 临时目录中的失败直接当成 ProjectDocs 的 TSF 协议错误。
开发和验收时应同时保留一份普通安装目录中的对照，后续修复以该对照为准。
