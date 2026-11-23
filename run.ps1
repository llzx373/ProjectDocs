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

.PARAMETER Probe
    构建并运行 benches 的探针；取值决定跑哪一个：
      `floor`   （默认）`probe`——进程内启动地板，输出一行 JSON
      `startup` `startup`——T1（main → 首帧提交）的跨进程测量，两种启动顺序对比

.PARAMETER Open
    构建后启动窗口并打开指定文件（R2 的肉眼验收入口）。启动脚本立刻返回，
    窗口会留在桌面上，按 Alt+F4 或关掉即可。

.PARAMETER Bench
    构建并运行 `gen` + `open`：造 8 MiB / 1 GiB 测试文件并测打开耗时（R1 的核心回归）。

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

    # Probe 是 string 而不是 switch：它要接受一个可选的探针名（floor|startup）。
    # 裸用 `-Probe` 时值绑定为 ''，等价于 floor。
    [Parameter(ParameterSetName = 'Probe')]
    [string]$Probe,

    [Parameter(ParameterSetName = 'Bench')]
    [switch]$Bench,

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
    $env:PDC_CARGO_HOME = 'C:\Users\llzx3\AppData\Local\Temp\pdc'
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
        & $startupExe --path $file --runs 20 --layer eager
        Write-Host '--- startup: lazy（先显示再映射，调研报告 T1 口径）---' -ForegroundColor Cyan
        & $startupExe --path $file --runs 20 --layer lazy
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

if ($Bench) {
    $didSomething = $true
    Invoke-Cargo @('build', '--release', '-p', 'projectdocs-benches')

    $genExe = Join-Path $env:CARGO_TARGET_DIR 'release/gen.exe'
    $openExe = Join-Path $env:CARGO_TARGET_DIR 'release/open.exe'
    $dataDir = Join-Path $repoRoot 'benchdata'
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

    $s8m = Join-Path $dataDir 's8m.bin'
    $s1g = Join-Path $dataDir 's1g.bin'

    & $genExe --path $s8m --bytes 8388608 --line-width 80
    & $genExe --path $s1g --bytes 1073741824 --line-width 120
    Write-Host '--- open: 8 MiB ---' -ForegroundColor Cyan
    & $openExe --path $s8m --runs 30
    Write-Host '--- open: 1 GiB ---' -ForegroundColor Cyan
    & $openExe --path $s1g --runs 30
    Write-Host '判据：两者的 map_us / total_us 必须同量级（<= 500 us），且 1 GiB 不得显著慢于 8 MiB。' -ForegroundColor Yellow
    exit $LASTEXITCODE
}

if (-not $didSomething) {
    Write-Host @"
ProjectDocs 构建脚本

用法：
  .\run.ps1 -Build                 以 release 构建整个工作区
  .\run.ps1 -Test                  cargo test --workspace
  .\run.ps1 -Probe                 构建并运行启动地板探针（probe）
  .\run.ps1 -Probe startup         T1（main → 首帧提交）跨进程测量，两种启动顺序对比
  .\run.ps1 -Open benchdata\s1g.bin  构建后弹出窗口并打开该文件
  .\run.ps1 -Bench                 gen + open：测 8 MiB / 1 GiB 的打开耗时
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
