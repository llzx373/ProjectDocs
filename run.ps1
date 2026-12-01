<#
.SYNOPSIS
    ProjectDocs 一键构建 / 运行 / 测试脚本。

.DESCRIPTION
    本机网络受限（直连 crates.io 会 DNS 失败），所以脚本把 CARGO_HOME 与代理
    按 README「构建与运行 › 本机构建（网络受限）」的约定设好后再调 cargo。

    构建产物固定在**仓库根**的 target/ 下（CARGO_TARGET_DIR 显式指向工作区根），
    不随脚本所在目录或当前 shell 的工作目录漂移。

    # 为什么不把程序参数做成脚本的具名参数

    `.\run.ps1 -Run --version` 这种写法在 PowerShell 里会坏：以 `--` 开头的 token
    会被当成脚本自己的参数名（`-version`）而报「找不到参数」。绕法（`--` 分隔符、
    `-RunArgs`）都很脆。所以本脚本对 `Run` 采取**显式剩余参数**语义：

        .\run.ps1 -Run --version
        .\run.ps1 -Run --startuptime --version
        .\run.ps1 -Run a.txt:12:3

    实现上 `Run` 是 string 类型（不是 switch），因为它要吃掉后面全部的 token；
    没有剩余 token 时 `-Run` 单独也能用（等价于无参数启动 editor）。

.PARAMETER Build
    以 release 配置构建整个工作区。

.PARAMETER Run
    运行 editor，`-Run` 之后的全部 token 原样透传给 editor。

.PARAMETER Test
    运行 cargo test --workspace。

.PARAMETER Verify
    **提交前自查**：一条命令跑完「构建 + 测试 + 关键基准的硬断言」。
    依次做五件事，任何一步失败就立刻以非零退出码停下：

      ① `cargo build --release`（要求**零警告**）
      ② `cargo test --workspace`（全部测试，含 `crates/conformance` 的文档一致性测试）
      ③ 关键基准的硬断言（这些 bin 自己会在不达标时返回非零退出码）：
         keystroke（8 MiB + 1 GiB：单键 ≤ 16 ms、每键读量 ≤ 128 KiB）
         highlight（一屏 ≤ 8 ms）
         save      （等长档只写 1 字节、峰值额外内存 ≤ 16 MiB）
         search    （1 GiB 首结果 ≤ 1 s、取消延迟 ≤ 200 ms）
         scroll    （每帧 ≤ 128 KiB、与文件大小无关）
         lines     （1 GiB 改第 100 万行：定位读 ≤ 128 KiB、等长写 == 改动字节）
       ④ 文档一致性（`cargo test -p projectdocs-conformance`，②已含，这里再单独点名）
       ⑤ **T3（NFR-1.2）**：`main` →「可输入」≤ 120 ms —— 真启动一次窗口，解析
          `editor.exe --json --startuptime --quit-after-first-message <s1g>` 的 JSON。
          三条判据缺一不可：`t3_measured` 为真（「没测到」不能当成 0 µs）、
          `t3_us` == `marks.input_ready`（守口径）、`t3_us` ≤ 120000 µs（守预算）。

    合计 **10 项**硬断言（③ 里 8 项基准 + ④ 大纲 + ⑤ T3）。

    > 阶段四曾修复过一次 T3 全文扫描（见 `research/phase-4/T3-INVESTIGATION.md`）；
    > C15 改为有界位置读取后，光标与括号路径再次出现冷行首定位回退。
    > C20 的原始标记见 `research/AI-WORKSPACE-READER-C20.json`；C22 已修复并验收。
    > 阈值一个字没动（120 ms 从头到尾没变过）：先查启动路径，不要去改阈值。

    **不跑** `tb2`（1 TiB 稀疏文件要 20–30 秒，且它测的是偏移运算，不是回归判据）
    与 `bw`（吞吐受页缓存影响，不适合当红/绿判据）。

    `-Verify` 只依赖 `benchdata/` 里的两个文件（`s8m.bin` / `s1g.bin`），
    缺了就先用 `gen` 造 —— 它**不会**去动 `benchdata/` 以外的任何东西。

.PARAMETER Probe
    构建并运行 benches 的探针；取值决定跑哪一个：
      `floor`   （默认）`probe`——进程内启动地板，输出一行 JSON
      `startup` `startup`——T1（main → 首帧提交）、T2（进程创建 → 首帧提交）与 **T3（main → 可输入）** 的跨进程测量，
                两种启动顺序各跑一遍

.PARAMETER Open
    构建后启动窗口并打开指定文件（R2 的肉眼验收入口）。启动脚本立刻返回，
    窗口会留在桌面上，按 Alt+F4 或关掉即可。

.PARAMETER Bench
    **跑全部基准**（15 个 bin），结果落到 `benchdata/results/<stamp>.json`
    （每行一个基准的 JSON 输出），并把每个基准「回答什么问题」打出来。

    15 个基准各自回答一个问题（这正是 SPEC §13「每个只回答一个问题」的落实）：
      gen       能不能在秒级造出一个指定大小/行密度的测试文件？（不做测量）
      open      打开要多久？它与文件大小有关吗？（映射 / 首屏 / 全索引）
      bw        扫描吞吐与线程扩展性 —— 「索引必须并行」的直接验证
      probe     进程启动地板（空程序 → 退出）有多高？
      tb2       超大文件（1 TiB 稀疏）的偏移运算与窗口滑动
      scroll    连续滚动每帧多久？读多少字节？（「滚动不读全文」的唯一直接证据）
      edit      编辑成本随片段数还是随文件大小增长？（txn = 生产路径 / raw = 旧路径）
      startup   真的启动一次 editor，T1（main → 首帧提交）、T2（进程创建 → 首帧提交）与 T3（→ 可输入）各是多少？
      tier      这个文件被判到哪一档？超长行会不会卡死？
      keystroke 一次按键多久、读多少字节？8 MiB 与 1 GiB 必须同一量级（NFR-1.5）
      save      保存要多久、峰值额外内存多少、等长档是否真的只写改动字节？（NFR-2.2）
      search    1 GB 里搜一个词组：多久出首结果（NFR-1.7 的 1 s）、多久扫完、取消延迟？
      highlight 一屏 26 行着色多久（≤ 8 ms？）、回扫 256 行代价、四档各是多少？（§8.1）
      diff      比较两个文件要多久、峰值额外内存多少？（2.1：1 GiB vs 1 GiB 的内存上界）
      lines     1 GiB 改第 100 万行读多少字节、写多少字节？（2.3：读 ≤ 128 KiB）

    用法：
      .\run.ps1 -Bench                    跑全部
      .\run.ps1 -BenchOnly open,scroll    只跑指定的几个（逗号分隔）

    耗时提示：全部跑一遍约 4–6 分钟（`tb2` 要 20–30 秒，`bw` 3 轮，
    `save` 在 1 GiB 上要写满一通全量重写）。

    > **`startup` 的测量纪律**（见 research/phase-1/RESULTS.md 开头）：
    > 它在 `-Bench` 里紧跟 `tb2`（一个 20–30 秒、16384 次 mmap 的重活），
    > T1 会被抬高到 ~49 ms；**单独跑三次是 38–40 ms**。要看 T1 请单独跑
    > `.\run.ps1 -Probe startup`，不要看 `-Bench` 里那一行。

    结果文件**不提交**（`benchdata/` 已被 .gitignore 排除）；要长期留存的数字
    请写进 `research/phase-1/RESULTS.md`（阶段一）或 `research/phase-2/RESULTS.md`（阶段二）。

.EXAMPLE
    .\run.ps1 -Build
    .\run.ps1 -Test
    .\run.ps1 -Probe
    .\run.ps1 -Probe startup
    .\run.ps1 -Open benchdata\s1g.bin
    .\run.ps1 -Bench
    .\run.ps1 -Run --version
    .\run.ps1 -Run --startuptime --version
    .\run.ps1 -Run --startuptime benchdata\s1g.bin
#>
[CmdletBinding(DefaultParameterSetName = 'None')]
param(
    [Parameter(ParameterSetName = 'Build')]
    [switch]$Build,

    [Parameter(ParameterSetName = 'Test')]
    [switch]$Test,

    # 提交前自查：构建 + 测试 + 关键基准硬断言（见 .PARAMETER Verify）。
    [Parameter(ParameterSetName = 'Verify')]
    [switch]$Verify,

    # Probe 是 string 而不是 switch：它要接受一个可选的探针名（floor|startup）。
    # 裸用 `-Probe` 时值绑定为 ''，等价于 floor。
    [Parameter(ParameterSetName = 'Probe')]
    [string]$Probe,

    # Bench 是 switch（裸用 `-Bench` 最自然，也是 README/CI 会写的形状）。
    # 想只跑某几个时用 -BenchOnly open,scroll。
    [Parameter(ParameterSetName = 'Bench')]
    [switch]$Bench,

    # 只跑指定的几个基准（逗号或空格分隔）。隐含 -Bench。
    [Parameter(ParameterSetName = 'Bench')]
    [string[]]$BenchOnly,

    [Parameter(ParameterSetName = 'Open', Mandatory = $true)]
    [string]$Open,

    # 注意：这里刻意用 `[Parameter(ValueFromRemainingArguments = $true)]`，
    # 且**不加** ParameterSetName —— 加 SetName 会让 PowerShell 试探性绑定参数时报
    # 「参数名 '' 存在歧义」。
    [Parameter(Mandatory = $false)]
    [string]$Run,

    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ProgramArgs
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# ── 构建环境 ────────────────────────────────────────────────────────────────
# CARGO_HOME 存放代理配置（<CARGO_HOME>/config.toml 里的 [http] proxy）。
# 允许用环境变量覆盖，方便其他机器/CI 不必改脚本。
if (-not $env:PDC_CARGO_HOME) {
    $env:PDC_CARGO_HOME = Join-Path $HOME '.cargo'
}
$env:CARGO_HOME = $env:PDC_CARGO_HOME

if (-not $env:PDC_HTTP_PROXY) {
    $env:PDC_HTTP_PROXY = 'http://127.0.0.1:7890'
}

$repoRoot = $PSScriptRoot
if (-not $repoRoot) { $repoRoot = (Get-Location).Path }

# 产物路径显式指向仓库根 target/，而不是依赖「当前目录在哪」。
$env:CARGO_TARGET_DIR = Join-Path $repoRoot 'target'

$editorExe = Join-Path $env:CARGO_TARGET_DIR 'release/editor.exe'
$probeExe = Join-Path $env:CARGO_TARGET_DIR 'release/probe.exe'

function Invoke-Cargo {
    param([Parameter(Mandatory)][string[]]$CargoArgs)

    Write-Host "> cargo $($CargoArgs -join ' ')" -ForegroundColor DarkGray
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo $($CargoArgs[0]) 失败（退出码 $LASTEXITCODE）"
        exit $LASTEXITCODE
    }
}

function Ensure-ProxyConfig {
    # 首次运行时把仓库里提交的示例配置拷到 CARGO_HOME；已存在则不动（尊重本机定制）。
    $cfg = Join-Path $env:CARGO_HOME 'config.toml'
    if (Test-Path $cfg) { return }

    $template = Join-Path $repoRoot '.hidden/cargo-config.toml'
    if (Test-Path $template) {
        New-Item -ItemType Directory -Force -Path $env:CARGO_HOME | Out-Null
        Copy-Item $template $cfg
        Write-Host "已创建 $cfg（来自 .hidden/cargo-config.toml）" -ForegroundColor Yellow
    }
}

Ensure-ProxyConfig

# ── 动作分发 ────────────────────────────────────────────────────────────────
$didSomething = $false

if ($Test) {
    $didSomething = $true
    Invoke-Cargo @('test', '--workspace')
}

if ($Verify) {
    $didSomething = $true
    $verifyFailures = New-Object System.Collections.Generic.List[string]

    # ① 构建：要求零警告。cargo 的警告走 stderr，`2>&1` 之后逐行查。
    Write-Host '=== ① cargo build --release（要求零警告）===' -ForegroundColor Cyan
    $buildOut = & cargo build --release 2>&1
    $buildCode = $LASTEXITCODE
    $warnings = @($buildOut | Where-Object { "$_".TrimStart().StartsWith('warning') })
    if ($warnings.Count -gt 0) {
        Write-Host "构建有 $($warnings.Count) 条警告：" -ForegroundColor Red
        $warnings | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
        $verifyFailures.Add("构建警告 $($warnings.Count) 条")
    } else {
        Write-Host '  零警告 ✅' -ForegroundColor Green
    }
    if ($buildCode -ne 0) {
        $buildOut | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
        Write-Error "cargo build --release 失败（退出码 $buildCode）"
        exit $buildCode
    }

    # ② 测试：全套（含文档一致性）。
    Write-Host '=== ② cargo test --workspace ===' -ForegroundColor Cyan
    $testOut = & cargo test --workspace 2>&1
    $testCode = $LASTEXITCODE
    $passed = 0; $failed = 0
    foreach ($l in $testOut) {
        if ("$l" -match 'test result: ok\. (\d+) passed; (\d+) failed') {
            $passed += [int]$Matches[1]; $failed += [int]$Matches[2]
        } elseif ("$l" -match 'test result: FAILED\. (\d+) passed; (\d+) failed') {
            $passed += [int]$Matches[1]; $failed += [int]$Matches[2]
        } elseif ("$l".TrimStart().StartsWith('warning') -or "$l".TrimStart().StartsWith('error')) {
            Write-Host "  $l" -ForegroundColor Red
        }
    }
    if ($testCode -ne 0 -or $failed -gt 0) {
        $verifyFailures.Add("测试失败 $failed 个（通过 $passed）")
        # 失败详情交回终端，否则只剩一个数字没有任何线索。
        $testOut | Where-Object { "$_" -match '^(failures:|test .* FAILED|---- )' } |
            ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    } else {
        Write-Host "  $passed passed / 0 failed ✅" -ForegroundColor Green
    }

    # ③ 关键基准的硬断言。这些 bin 自己在不达标时返回非零 —— 我们只认退出码，
    #    不解析 JSON（判据属于基准，脚本不该有第二份阈值）。
    Write-Host '=== ③ 关键基准硬断言 ===' -ForegroundColor Cyan
    $bin = Join-Path $env:CARGO_TARGET_DIR 'release'
    $dataDir = Join-Path $repoRoot 'benchdata'
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    $s8m = Join-Path $dataDir 's8m.bin'
    $s1g = Join-Path $dataDir 's1g.bin'
    if (-not (Test-Path $s8m)) {
        Write-Host '缺少 s8m.bin，先造……' -ForegroundColor Yellow
        & (Join-Path $bin 'gen.exe') --path $s8m --bytes 8388608 --line-width 80 | Out-Null
    }
    if (-not (Test-Path $s1g)) {
        Write-Host '缺少 s1g.bin，先造……' -ForegroundColor Yellow
        & (Join-Path $bin 'gen.exe') --path $s1g --bytes 1073741824 --line-width 120 | Out-Null
    }

    # 名字 / 参数 / 它守的那条硬指标（第三列用于失败时报给人看）。
    $checks = @(
        @{ n = 'keystroke'; a = @('--path', $s8m, '--keys', '300');  what = 'NFR-1.5：8 MiB 单键 ≤ 16 ms、每键 ≤ 128 KiB' }
        @{ n = 'keystroke'; a = @('--path', $s1g, '--keys', '300');  what = 'NFR-1.5：1 GiB 单键 ≤ 16 ms（与大小无关）' }
        @{ n = 'highlight'; a = @('--path', (Join-Path $repoRoot 'crates/highlight/src/scan.rs'), '--runs', '20'); what = '§8.1：一屏 26 行着色 ≤ 8 ms' }
        @{ n = 'save';      a = @('--path', $s8m, '--runs', '3');    what = 'NFR-2.2：等长档只写 1 字节、峰值额外内存 ≤ 16 MiB' }
        # search 这一项必须用**文件里真的存在**的串，并加 `--expect-hit`：
        # 否则无命中时 `first_hit_us` 是 null，「首结果 ≤ 1 s」就成了一句空话 ——
        # 这正是它过去一整个阶段静默通过的原因（`needle` 在 gen 的填充字母表里不存在）。
        # `abcdefghij` 是填充串的前 10 个字符，1 GiB 里约 1,790 万处命中。
        @{ n = 'search';    a = @('--path', $s1g, '--pattern', 'abcdefghij', '--mode', 'first', '--expect-hit'); what = 'NFR-1.7：1 GiB 首结果 ≤ 1 s（必须真的命中）' }
        @{ n = 'search';    a = @('--path', $s1g, '--pattern', 'needle', '--mode', 'stream', '--cancel-after-ms', '20'); what = 'NFR-2.4：取消延迟 ≤ 200 ms' }
        @{ n = 'scroll';    a = @('--path', $s1g, '--runs', '30');   what = 'NFR-1.6：帧 ≤ 8 ms 稳态、每帧 ≤ 128 KiB' }
        # **阶段四 2.3**（PLAN §7 要求新增的那条）：1 GiB 改第 100 万行的
        # **读量** ≤ 128 KiB、**写量** == 改动字节。判据全在 `lines` 基准里。
        @{ n = 'lines';     a = @('--path', $s1g, '--line', '1000000'); what = '2.3：1 GiB 改第 100 万行读 ≤ 128 KiB、等长写 == 改动字节' }
    )
    foreach ($c in $checks) {
        $exe = Join-Path $bin "$($c.n).exe"
        if (-not (Test-Path $exe)) { $verifyFailures.Add("找不到 $exe"); continue }
        $out = & $exe @($c.a) 2>&1
        $code = $LASTEXITCODE
        $json = @($out | Where-Object { "$_".TrimStart().StartsWith('{') }) -join ' '
        if ($code -ne 0) {
            $verifyFailures.Add("$($c.n) 失败（退出码 $code）：$($c.what)")
            Write-Host "  ✗ $($c.n) —— $($c.what)" -ForegroundColor Red
            Write-Host "    $json" -ForegroundColor DarkGray
        } else {
            Write-Host "  ✓ $($c.n) —— $($c.what)" -ForegroundColor Green
        }
    }

    # ④ **批次 4.1**：Markdown 大纲的解析上界（PLAN §6）。
    #
    # 与上面 7 项不同：它住在 `editor.exe` 里（`--outline-probe`），因为它量的是
    # 「真实打开那么大的一份 Markdown 时，按 Ctrl+Shift+O 要等多久」那一段。
    # 判据在 `editor` 自己那一侧（读出超过 `outline::MAX_BYTES` 就返回非零），
    # 脚本只认退出码 —— 与上面「判据属于基准，脚本不该有第二份阈值」同一条纪律。
    Write-Host '=== ④ 大纲解析上界（批次 4.1）===' -ForegroundColor Cyan
    $md = Join-Path $repoRoot '.pdc-tmp\outline-verify-1mib.md'
    if (-not (Test-Path $md)) {
        New-Item -ItemType Directory -Force -Path (Split-Path $md) | Out-Null
        $sb = New-Object System.Text.StringBuilder
        $i = 0
        while ($sb.Length -lt 1048576) {
            [void]$sb.AppendLine("# 第 $i 节")
            for ($k = 0; $k -lt 60; $k++) { [void]$sb.AppendLine('正文段落。' + ('word ' * 40)) }
            $i++
        }
        [System.IO.File]::WriteAllText($md, $sb.ToString(), (New-Object System.Text.UTF8Encoding($false)))
    }
    $outlineExe = Join-Path $bin 'editor.exe'
    if (-not (Test-Path $outlineExe)) {
        $verifyFailures.Add("找不到 $outlineExe")
    } else {
        # **批次 1c**：`editor.exe` 现在是 **GUI 子系统**（双击不再有黑色命令行窗口）。
        # PowerShell 判「要不要等子进程」看的是 PE 子系统位 —— 对 GUI 程序它**不等**，
        # 直接 `$out = & $editorExe …` 会拿到空数组。加一个管道消费者
        # （`Out-String -Stream`）就回到「等它跑完再收输出」的路径（实测）。
        # 另一种写法是 `cmd /c`；见 `crates/shell/src/console.rs` 的模块文档。
        $out = & $outlineExe --outline-probe $md --runs 10 --json 2>&1 | Out-String -Stream
        $code = $LASTEXITCODE
        if ($code -ne 0) {
            $verifyFailures.Add("outline 失败（退出码 $code）：4.1 读的字节数不得超过 outline::MAX_BYTES（1 MiB）")
            Write-Host '  ✗ outline —— 4.1 解析上界' -ForegroundColor Red
            Write-Host "    $out" -ForegroundColor DarkGray
        } else {
            Write-Host '  ✓ outline —— 4.1：1 MiB Markdown 的读/解析有上界，几十毫秒内出标题树' -ForegroundColor Green
        }
    }

    # ⑤ **批次 0.7 + T3 调查**：T3（`main` →「可输入」）的硬断言 —— NFR-1.2 的 120 ms。
    #
    # C20 已把当前回退定位到 `prime_caret` 的重复冷行首定位，原始标记见
    # `research/AI-WORKSPACE-READER-C20.json`。C22 已修复并通过三轮场景矩阵；
    # 阈值仍是 120 ms，不要调整阈值或挪动测量终点。
    #
    # 与 ③④ 不同，这一项**必须解析 JSON**：`editor.exe --json --startuptime` 退出码
    # 永远 0（启动成功），判据只能看数字。三条缺一不可：
    #   1. `t3_measured` 必须为 true —— 否则 `--quit-after-first-frame` 那条路径会给
    #      一个 `t3_us: 0`，「没测到」会被当成「0 µs」而假绿。**先看这一条。**
    #   2. `t3_us` 必须等于 `marks.input_ready` —— 两者是同一次测量的两个出口，
    #      守的是**口径**（提交 515c8d0 之前 `t3_us` 恒为 0，正是取值挪早了），
    #      不是性能。
    #   3. `t3_us` ≤ 120000（NFR-1.2）。
    Write-Host '=== ⑤ T3（NFR-1.2）：main → 可输入（预算 120 ms）===' -ForegroundColor Cyan
    $t3BudgetUs = 120000
    if (-not (Test-Path $s1g)) {
        $verifyFailures.Add("找不到 $s1g（T3 需要它来真实启动一次窗口）")
        Write-Host "  ✗ T3 —— 缺少 $s1g，无法测量" -ForegroundColor Red
    } elseif (-not (Test-Path $editorExe)) {
        $verifyFailures.Add("找不到 $editorExe")
        Write-Host "  ✗ T3 —— 找不到 $editorExe" -ForegroundColor Red
    } else {
        # 真启动一次窗口并加载 1 GiB。`2>&1` 因为有 stderr 混入，
        # 照 ③ 节的形状只挑以 `{` 开头的那一行（这里会输出两行：启动一行 + 退出时
        # 补上 `quit_after_first_message` 打点的一行；两行的 `t3_us` 相同，取第一行）。
        #
        # **批次 1c**：末尾的 `| Out-String -Stream` **不是**装饰 —— `editor.exe` 是
        # GUI 子系统，PowerShell 的 `&` 对它不等（会拿到空数组，T3 变成「没测到」）。
        # 管道消费者让 PowerShell 等（实测：一个 1.5 s 的 GUI 探针，`&` 0.03 s 就返回，
        # `| Out-String` 则等满 1.6 s 并收到输出）。
        $previousOutputEncoding = [Console]::OutputEncoding
        try {
            [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
            $out = & $editorExe --json --startuptime --quit-after-first-message $s1g 2>&1 | Out-String -Stream
        } finally {
            [Console]::OutputEncoding = $previousOutputEncoding
        }
        $t3JsonLine = @($out | Where-Object { "$_".TrimStart().StartsWith('{') }) | Select-Object -First 1
        $t3 = $null
        if (-not $t3JsonLine) {
            $verifyFailures.Add('T3 没测到：--startuptime 没有输出可解析的 JSON 行')
            Write-Host '  ✗ T3 —— 没测到：--startuptime 没有输出可解析的 JSON 行' -ForegroundColor Red
            Write-Host "    $out" -ForegroundColor DarkGray
        } else {
            try { $t3 = $t3JsonLine | ConvertFrom-Json } catch { $t3 = $null }
        }
        if ($t3JsonLine -and -not $t3) {
            $verifyFailures.Add('T3 没测到：--startuptime 的 JSON 解析失败')
            Write-Host '  ✗ T3 —— 没测到：JSON 解析失败' -ForegroundColor Red
            Write-Host "    $t3JsonLine" -ForegroundColor DarkGray
        } elseif ($t3) {
            $t3Measured = ($t3.t3_measured -eq $true)
            $t3Us = if ($null -ne $t3.t3_us) { [long]$t3.t3_us } else { -1 }
            $t3Mark = if ($null -ne $t3.marks -and $null -ne $t3.marks.input_ready) { [long]$t3.marks.input_ready } else { -1 }
            $bad = New-Object System.Collections.Generic.List[string]

            # 判据 1：没测到 ≠ 0 µs。
            if (-not $t3Measured) {
                $bad.Add('t3_measured 不为 true')
                $verifyFailures.Add('T3 没测到（t3_measured 不为 true）—— t3_us 此时无意义，不能当成 0 µs')
                Write-Host '  ✗ T3 没测到 —— t3_measured 不为 true' -ForegroundColor Red
                Write-Host '    --quit-after-first-message 这条路径必须能打上 input_ready；' -ForegroundColor DarkGray
                Write-Host '    测得 false 说明又回到「打点没触发就报 0」的状态了。' -ForegroundColor DarkGray
            }

            # 判据 2：口径 —— 两个出口必须指向同一次测量。
            if ($t3Us -ne $t3Mark) {
                $bad.Add("t3_us($t3Us) ≠ marks.input_ready($t3Mark)")
                $verifyFailures.Add("T3 口径不一致：t3_us=$t3Us 但 marks.input_ready=$t3Mark（取值又被挪早了）")
                Write-Host "  ✗ T3 口径不一致 —— t3_us=$t3Us，marks.input_ready=$t3Mark" -ForegroundColor Red
                Write-Host '    两者必须是同一次测量的两个出口（见提交 515c8d0）。' -ForegroundColor DarkGray
            }

            # 判据 3：NFR-1.2 的预算。**不要**为了让这一项变绿而放宽它。
            if ($t3Measured -and $t3Us -gt $t3BudgetUs) {
                $ratio = [math]::Round($t3Us / $t3BudgetUs, 1)
                $bad.Add("$t3Us µs > $t3BudgetUs µs（超 $ratio 倍）")
                $verifyFailures.Add("T3 超预算：实测 $t3Us µs（$([math]::Round($t3Us / 1000.0, 0)) ms），预算 $t3BudgetUs µs（120 ms），超 $ratio 倍")
                Write-Host "  ✗ T3 —— 实测 $t3Us µs（$([math]::Round($t3Us / 1000.0, 0)) ms），超预算 $ratio 倍" -ForegroundColor Red
                Write-Host '    对照 C20/C22 报告，检查冷行首定位与后台索引竞争是否回归。' -ForegroundColor Yellow
                Write-Host '    先查启动路径与 C20 基线标记，不要改阈值。' -ForegroundColor Yellow
            }

            if ($bad.Count -eq 0) {
                Write-Host "  ✓ T3 —— 实测 $t3Us µs（预算 $t3BudgetUs µs）" -ForegroundColor Green
            }
        }
    }

    Write-Host ''
    if ($verifyFailures.Count -gt 0) {        Write-Host '=== 自查未通过 ===' -ForegroundColor Red
        $verifyFailures | ForEach-Object { Write-Host "  · $_" -ForegroundColor Red }
        exit 1
    }
    Write-Host "=== 自查通过：零警告、$passed 个测试全绿、10 项基准硬断言全部 ok ===" -ForegroundColor Green
    exit 0
}

if ($Build -or $Run -or $PSBoundParameters.ContainsKey('Run')) {
    $didSomething = $true
    Invoke-Cargo @('build', '--release')
    if (Test-Path $editorExe) {
        $size = (Get-Item $editorExe).Length
        Write-Host ("构建完成：{0}（{1:N0} 字节，{2:N1} MiB）" -f $editorExe, $size, ($size / 1MB)) -ForegroundColor Green
    }
}

if ($Run -or $PSBoundParameters.ContainsKey('Run')) {
    # 先构建，再直接执行 exe：避免 `cargo run` 每回合都重新解析 manifest，
    # 那部分耗时会被误计入启动时间。
    $argv = @()
    if ($Run) { $argv += $Run }
    if ($ProgramArgs) { $argv += $ProgramArgs }
    Write-Host "> editor $($argv -join ' ')" -ForegroundColor DarkGray
    & $editorExe @argv
    exit $LASTEXITCODE
}

if ($Probe -or $PSBoundParameters.ContainsKey('Probe')) {
    $didSomething = $true
    $which = if ($Probe) { $Probe.ToLowerInvariant() } else { 'floor' }

    if ($which -eq 'startup') {
        # startup 要启动 editor 子进程，因此 editor 与 benches 都要构建。
        $startupExe = Join-Path $env:CARGO_TARGET_DIR 'release/startup.exe'
        Invoke-Cargo @('build', '--release', '-p', 'projectdocs-benches', '-p', 'projectdocs-shell')
        $file = Join-Path $repoRoot 'benchdata/s1g.bin'
        if (-not (Test-Path $file)) {
            Write-Host "缺少 $file，先生成……" -ForegroundColor Yellow
            & (Join-Path $env:CARGO_TARGET_DIR 'release/gen.exe') --path $file --bytes 1073741824 --line-width 120
        }
        Write-Host '--- startup: eager（先映射再显示，SPEC §6.1）---' -ForegroundColor Cyan
        & $startupExe --path $file --runs 20 --layer eager --probe t1
        Write-Host '--- startup: lazy（先显示再映射，调研报告 T1 口径）---' -ForegroundColor Cyan
        & $startupExe --path $file --runs 20 --layer lazy --probe t1
        # T3（NFR-1.2）：`main` →「可输入」。与上面两档**不是同一把尺子**
        # （一个是首帧提交、一个是最早能收键盘），别相加也别比大小。
        # 口径见 crates/shell/src/main.rs 的 TRACE_INPUT_READY。
        Write-Host '--- startup: T3 eager（main → 可输入，NFR-1.2）---' -ForegroundColor Cyan
        & $startupExe --path $file --runs 20 --layer eager --probe t3
        Write-Host '--- startup: T3 lazy（main → 可输入，NFR-1.2）---' -ForegroundColor Cyan
        & $startupExe --path $file --runs 20 --layer lazy --probe t3
        exit $LASTEXITCODE
    }

    if ($which -ne 'floor') {
        Write-Error "未知探针：$which（可用：floor | startup）"
        exit 2
    }

    Invoke-Cargo @('build', '--release', '-p', 'projectdocs-benches')
    & $probeExe
    exit $LASTEXITCODE
}

if ($PSBoundParameters.ContainsKey('Open')) {
    $didSomething = $true
    Invoke-Cargo @('build', '--release')
    $target = if (Test-Path $Open) {
        (Resolve-Path $Open).Path
    } else {
        Join-Path $repoRoot $Open
    }
    if (-not (Test-Path $target)) {
        Write-Error "找不到要打开的文件：$Open"
        exit 1
    }
    # 不 Wait：脚本立刻返回，窗口留在桌面上（这样也能被截图脚本赶上）。
    # 打印 PID 与窗口标题，方便后续按需关闭。
    Write-Host "> editor $target" -ForegroundColor DarkGray
    $proc = Start-Process -FilePath $editorExe -ArgumentList @($target) -PassThru
    Write-Host ("已启动窗口：PID {0}；标题 'ProjectDocs — {1}'" -f $proc.Id, $target) -ForegroundColor Green
    Write-Host '按 Alt+F4 或点关闭按钮退出。' -ForegroundColor Yellow
    exit 0
}

if ($PSBoundParameters.ContainsKey('Bench') -or $BenchOnly) {
    $didSomething = $true
    Invoke-Cargo @('build', '--release', '-p', 'projectdocs-benches', '-p', 'projectdocs-shell')

    $bin = $env:CARGO_TARGET_DIR + '\release'
    $dataDir = Join-Path $repoRoot 'benchdata'
    $resultDir = Join-Path $dataDir 'results'
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    New-Item -ItemType Directory -Force -Path $resultDir | Out-Null

    $stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
    $resultFile = Join-Path $resultDir "$stamp.json"
    $lines = New-Object System.Collections.Generic.List[string]

    # 要跑哪些（裸 `-Bench` 跑全部；`-BenchOnly open,scroll` 只跑指定的）。
    $all = @('gen', 'open', 'bw', 'probe', 'tb2', 'scroll', 'edit', 'keystroke', 'save', 'search', 'startup', 'tier', 'highlight', 'diff', 'lines')
    $wanted = if ($BenchOnly) {
        ($BenchOnly -join ',') -split '[,\s]+' | Where-Object { $_ }
    } else {
        $all
    }
    $unknown = $wanted | Where-Object { $all -notcontains $_ }
    if ($unknown) {
        Write-Error "未知基准：$($unknown -join ', ')（可用：$($all -join ' | ')）"
        exit 2
    }

    # 每个基准「回答什么问题」—— SPEC §13 的要求，也让人不必翻文档就看懂输出。
    $questions = @{
        gen     = '能不能在秒级造出一个指定大小/行密度的测试文件？'
        open    = '打开要多久？它与文件大小有关吗？（映射 / 首屏 / 全索引）'
        bw      = '扫描吞吐与线程扩展性 —— SPEC §7.3「索引必须并行」的直接验证'
        probe   = '进程启动地板（空程序 → 退出）有多高？'
        tb2     = '超大文件（1 TiB 稀疏）的偏移运算与窗口滑动是否仍然与 32 位无关'
        scroll  = '连续滚动每帧多久、读多少字节？（滚动不读全文的唯一直接证据）'
        edit    = '编辑成本随片段数还是随文件大小增长？（txn = 生产路径 / raw = 旧路径）'
        keystroke = '一次按键（插入→提交→跟随→重排一屏）多久、读多少字节？与文件大小无关吗？'
        save    = '保存要多久、峰值额外内存多少、等长档是否真的只写改动字节？（P5 / SPEC §6.3）'
        search  = '1 GB 里搜一个词组：多久出首结果（NFR-1.7 的 1 s）、多久扫完、扫了多少字节、取消延迟？'
        startup = '真的启动一次 editor，T1（main → 首帧提交）、T2（进程创建 → 首帧提交）与 T3（→ 可输入）各是多少？'
        tier    = '这个文件被判到哪一档？超长行会不会卡死？'
        highlight = '一屏 26 行着色多久（≤ 8 ms？）、回扫 256 行代价、四档各是多少？（P8 / SPEC §8）'
        diff    = '比较两个文件要多久、峰值额外内存多少？（2.1：「1 GiB vs 1 GiB 的内存上界要实测」）'
        lines   = '1 GiB 改第 100 万行读多少字节、写多少字节？（2.3：读 ≤ 128 KiB、写 == 改动字节）'
    }

    function Invoke-Bench {
        param([string]$Name, [string[]]$CommandArgs, [string]$Note = '')
        Write-Host "--- $Name ：$($questions[$Name]) ---" -ForegroundColor Cyan
        if ($Note) { Write-Host "    $Note" -ForegroundColor DarkGray }
        $exe = Join-Path $bin "$Name.exe"
        if (-not (Test-Path $exe)) {
            Write-Error "找不到 $exe（先跑一次 cargo build --release -p projectdocs-benches）"
            exit 1
        }
        $out = & $exe @CommandArgs 2>&1
        $code = $LASTEXITCODE
        # 只有 stdout 里的 JSON 行进结果文件（stderr 是诊断，人读）。
        foreach ($line in $out) {
            $text = "$line"
            if ($text.TrimStart().StartsWith('{')) {
                $lines.Add("{$Name} $text".Replace("{$Name} ", ''))
                Write-Host $text
            } else {
                Write-Host $text -ForegroundColor DarkGray
            }
        }
        if ($code -ne 0) {
            Write-Error "$Name 失败（退出码 $code）"
            exit $code
        }
    }

    # ── 测试数据（按需生成；benchdata/ 不进仓库）──────────────────────────
    $s8m = Join-Path $dataDir 's8m.bin'
    $s1g = Join-Path $dataDir 's1g.bin'
    $ll100m = Join-Path $dataDir 'longline100m.txt'

    if ($wanted -contains 'gen') {
        Invoke-Bench gen @('--path', $s8m, '--bytes', '8388608', '--line-width', '80')
        Invoke-Bench gen @('--path', $s1g, '--bytes', '1073741824', '--line-width', '120')
    } elseif (-not (Test-Path $s1g)) {
        Write-Host "缺少 $s1g，先补生成……" -ForegroundColor Yellow
        & (Join-Path $bin 'gen.exe') --path $s8m --bytes 8388608 --line-width 80 | Out-Null
        & (Join-Path $bin 'gen.exe') --path $s1g --bytes 1073741824 --line-width 120 | Out-Null
    }

    if ($wanted -contains 'open') {
        Invoke-Bench open @('--path', $s8m, '--runs', '30')
        Invoke-Bench open @('--path', $s1g, '--runs', '30')
    }
    if ($wanted -contains 'bw') {
        Invoke-Bench bw @('--path', $s1g, '--threads', '1,8', '--runs', '3')
    }
    if ($wanted -contains 'probe') {
        Invoke-Bench probe @()
    }
    if ($wanted -contains 'tb2') {
        Invoke-Bench tb2 @('--path', (Join-Path $dataDir 'tb-1tib.bin')) '生成 1 TiB 稀疏文件（占盘近 0），首次约 25–30 秒'
    }
    if ($wanted -contains 'scroll') {
        Invoke-Bench scroll @('--path', $s1g, '--runs', '100')
        Invoke-Bench scroll @('--path', $s8m, '--runs', '100')
        Invoke-Bench scroll @('--path', $s1g, '--jump-end')
    }
    if ($wanted -contains 'edit') {
        # 两条路径都跑：txn 是生产路径，raw 是 P1 的旧路径（对照）。
        # 数字要看绝对成本（last_us_p50），不要看 growth_ratio —— 见 phase-2/RESULTS.md §2.4。
        Invoke-Bench edit @('--path', $s1g, '--edits', '2000', '--mode', 'txn')
        Invoke-Bench edit @('--path', $s1g, '--edits', '2000', '--mode', 'raw')
    }
    if ($wanted -contains 'startup') {
        Invoke-Bench startup @('--path', $s1g, '--runs', '20')
    }
    if ($wanted -contains 'keystroke') {
        # **必须跑两个尺寸**：1 GiB 与 8 MiB 报出同一量级才是「按键与文件大小无关」
        # 的证据（P4b 之前 1 GiB 上单次按键实测 237 ms）。
        Invoke-Bench keystroke @('--path', $s8m, '--keys', '300')
        Invoke-Bench keystroke @('--path', $s1g, '--keys', '300')
    }
    if ($wanted -contains 'save') {
        # **两个尺寸**：峰值额外内存必须在 8 MiB 与 1 GiB 上**相同**（约 4.19 MB）——
        # 那才是「保存的内存与文件大小无关」的证据。等长档的写出字节数必须恒为 1。
        Invoke-Bench save @('--path', $s8m, '--runs', '7')
        Invoke-Bench save @('--path', $s1g, '--runs', '7')
    }
    if ($wanted -contains 'search') {
        # **三个数字一起看**（P7 / NFR-1.7）：
        # ① 首结果必须 ≤ 1 s（硬断言，失败返回非零退出码）—— 但下面用的是无命中的串，
        #    所以这一条在这里**不生效**（`first_hit_us` 是 null，断言空转）；
        #    要验证 NFR-1.7 本身请跑 `-Verify`，那里是 `abcdefghij --expect-hit`；
        # ② 扫完的吞吐（它决定「最坏情况等多久」）；
        # ③ 实际扫了多少字节 —— 必须 ≈ 文件大小；显著更大说明窗口拼接在重扫。
        # 另外单独跑一次「取消延迟」：置标志之后多久真的停下来。
        # `needle` 在这里**故意**是一个必然无命中的串（gen 的填充字母表里没有它）：
        # 这几行测的是「无命中的代价」—— 扫完全文要多久，那是首结果延迟的**最坏上界**。
        # 与 `-Verify` 的命中口径**不同**：那边必须真的命中（`abcdefghij --expect-hit`），
        # 因为 NFR-1.7 问的是「搜到第一个结果要多久」。两种口径都要有，但别把它们混为一谈。
        # 换串会让这几行与 P7/P8 的历史对照数字不可比，所以保留。
        Invoke-Bench search @('--path', $s1g, '--pattern', 'needle', '--mode', 'stream')
        Invoke-Bench search @('--path', $s1g, '--pattern', 'needle', '--mode', 'sync')
        Invoke-Bench search @('--path', $s1g, '--pattern', 'needle', '--mode', 'first')
        Invoke-Bench search @('--path', $s1g, '--pattern', 'needle', '--mode', 'stream', '--cancel-after-ms', '20')
        # 8 MiB 的对照：首结果与 1 GB 上**同一量级**才是「与文件大小无关」的证据。
        Invoke-Bench search @('--path', $s8m, '--pattern', 'needle', '--mode', 'stream')
    }
    if ($wanted -contains 'tier') {        if (-not (Test-Path $ll100m)) {
            Write-Host "缺少 $ll100m，用 gen 造一条 100 MB 的单行……" -ForegroundColor Yellow
            # 单行 = 行宽大于文件大小，于是整份文件只有一条没有行尾的行。
            & (Join-Path $bin 'gen.exe') --path $ll100m --bytes 104857600 --line-width 209715200 | Out-Null
        }
        Invoke-Bench tier @('--path', $s1g)
        Invoke-Bench tier @('--path', $s8m)
        Invoke-Bench tier @('--path', $ll100m, '--longline')
    }
    if ($wanted -contains 'highlight') {
        # 高亮要一个**真实源码**文件：`s1g.bin` 没有扩展名 → 纯文本档（测不到状态机）。
        # 所以这里拿本仓库的一个源文件当输入，并额外用 8 MiB 文件证明「与大小无关」。
        $srcRs = Join-Path $repoRoot 'crates/highlight/src/scan.rs'
        Invoke-Bench highlight @('--path', $srcRs, '--runs', '30') '真实源码（Rust）：一屏 26 行'
        # 7 MB 的对照（同一个源文件重复 200 次，仍是 .rs 扩展名）：
        # 一屏成本必须与 37 KB 的那份**同一量级** —— 那是「与文件大小无关」的证据。
        $hlBig = Join-Path $dataDir 'highlight_big.rs'
        if (-not (Test-Path $hlBig)) {
            Write-Host "造 $hlBig（37 KB 源码 × 200 = 约 7.4 MB）……" -ForegroundColor Yellow
            $chunk = [System.IO.File]::ReadAllBytes($srcRs)
            $fs = [System.IO.File]::Create($hlBig)
            for ($i = 0; $i -lt 200; $i++) { $fs.Write($chunk, 0, $chunk.Length) }
            $fs.Close()
        }
        Invoke-Bench highlight @('--path', $hlBig, '--runs', '10') '4.3 MB 同名源码：成本应当与上一个同一量级'
        Invoke-Bench highlight @('--path', $srcRs, '--runs', '10', '--tier', 'structural') '结构档：仅结构色'
        Invoke-Bench highlight @('--path', $srcRs, '--runs', '10', '--tier', 'plain') '纯文本档：不着色'
    }
    if ($wanted -contains 'diff') {
        # 2.1 的验收是「1 GiB vs 1 GiB 的内存上界要实测」。三行分别是：
        #   ① 8 MiB 相同文件（短路路径的日常形状）；
        #   ② **1 GiB vs 1 GiB 相同**（内存上界的直接答案：应当只有两个 1 MiB 缓冲）；
        #   ③ 1 GiB vs 1 GiB **只改一个字节**（复制不在计时内；测中间段裁剪）。
        Invoke-Bench diff @('--a', $s8m, '--b', $s8m) '相同文件：短路，峰值只该有两个 1 MiB 缓冲'
        Invoke-Bench diff @('--a', $s1g, '--b', $s1g) '**1 GiB vs 1 GiB 相同**：2.1 的内存上界'
        Invoke-Bench diff @('--a', $s1g, '--mutate') '1 GiB vs 1 GiB 只改一字节（复制不计入耗时）'
    }
    if ($wanted -contains 'lines') {
        # 2.3 的验收（PLAN §7 要求新增的硬断言）：定位读 ≤ 128 KiB、等长写 == 改动字节。
        # 它自己在 `.pdc-tmp/bench-lines/` 复制一份再改，不动 benchdata。
        Invoke-Bench lines @('--path', $s1g, '--line', '1000000') '1 GiB 改第 100 万行'
    }

    Set-Content -Path $resultFile -Value $lines -Encoding UTF8
    Write-Host ''
    Write-Host "全部基准完成：$($lines.Count) 行 JSON 已写入" -ForegroundColor Green
    Write-Host "  $resultFile" -ForegroundColor Green
    Write-Host '  （benchdata/ 已被 .gitignore 排除；长期留存的数字请写进 research/phase-1/RESULTS.md）' -ForegroundColor DarkGray
    exit 0
}

if (-not $didSomething) {
    Write-Host @"
ProjectDocs 构建脚本

用法：
  .\run.ps1 -Build                 以 release 构建整个工作区
  .\run.ps1 -Test                  cargo test --workspace
  .\run.ps1 -Verify                提交前自查：构建 + 测试 + 关键基准硬断言
  .\run.ps1 -Probe                 构建并运行启动地板探针（probe）
  .\run.ps1 -Probe startup         T1（main → 首帧提交）跨进程测量，两种启动顺序对比
  .\run.ps1 -Open benchdata\s1g.bin  构建后弹出窗口并打开该文件
  .\run.ps1 -Bench                 跑全部基准，结果落 benchdata\results\<stamp>.json
  .\run.ps1 -BenchOnly open,scroll 只跑指定的几个基准
  .\run.ps1 -Run --version         运行 editor 并透传参数
  .\run.ps1 -Run --startuptime --version
  .\run.ps1 -Run --startuptime benchdata\s1g.bin
  .\run.ps1 -Run --help
  .\run.ps1 -Run a.txt:12:3

环境：
  CARGO_HOME       = $env:CARGO_HOME
  CARGO_TARGET_DIR = $env:CARGO_TARGET_DIR
  代理             = $env:PDC_HTTP_PROXY（配置在 <CARGO_HOME>\config.toml）
"@
}

