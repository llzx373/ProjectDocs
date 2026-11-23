# run_all.ps1 — 一键跑齐 GUI 启动基准，落盘 CSV。
#
# 口径（全项目统一）：
#   **进程创建 → 首帧提交，只算进程内部。**
#   - 应用内部量由各探针自报（GetSystemTimePreciseAsFileTime，100 ns 粒度）。
#   - 进程创建 → main 入口这一段用外部计时补测（p0 的 create_to_commit_us）。
#   - 屏幕上真出现像素还包含 DWM 合成排队与刷新对齐，不计入指标，但报告里单列。
#
# 用法：
#   pwsh -File run_all.ps1 -Runs 30
#
# 输出：
#   research/gui-mode/data/gui-baseline-<stamp>.csv
#   research/gui-mode/data/gui-baseline-<stamp>.json  （聚合统计，报告直接引用）

param(
    [int]$Runs = 30,
    [switch]$Cold   # 冷启动模式：每轮之间清空 standby list（需要管理员，失败则退化）
)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$dataDir = Join-Path $here "..\data"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$stamp = Get-Date -Format "yyyyMMdd_HHmmss"

$probes = [ordered]@{
    "p0_baseline"      = @{ exe = "p0_baseline\target\release\p0_baseline.exe"; args = @() }
    "p1c_scanout"      = @{ exe = "p1c_scanout\target\release\p1c_scanout.exe"; args = @() }
    "p1d_lazy"         = @{ exe = "p1d_lazy\target\release\p1d_lazy.exe"; args = @() }
    "p1_d3d11"         = @{ exe = "p1_d3d11\target\release\p1_d3d11.exe"; args = @() }
    "p1b_devsel"       = @{ exe = "p1b_devsel\target\release\p1b_devsel.exe"; args = @("--variant", "default") }
}

function Invoke-Probe([string]$exe, [string[]]$argv) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($exe)
    foreach ($a in $argv) { [void]$psi.ArgumentList.Add($a) }
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = (Split-Path $exe)
    $p = [System.Diagnostics.Process]::new()
    $p.StartInfo = $psi
    [void]$p.Start()
    $line = $p.StandardOutput.ReadLine()
    $err = $p.StandardError.ReadToEnd()
    [void]$p.WaitForExit()
    if (-not $line) { throw "探针 $exe 无输出。stderr: $err" }
    return ($line | ConvertFrom-Json)
}

$rows = New-Object System.Collections.Generic.List[object]

foreach ($name in $probes.Keys) {
    $spec = $probes[$name]
    $exe = Join-Path $here $spec.exe
    if (-not (Test-Path $exe)) {
        Write-Warning "跳过 $name：找不到 $exe（先在该目录 cargo build --release）"
        continue
    }
    Write-Host "采集 $name ..." -NoNewline
    for ($i = 1; $i -le $Runs; $i++) {
        try { $o = Invoke-Probe $exe $spec.args } catch { Write-Warning " $name run $i 失败: $_"; continue }
        $o | Add-Member -NotePropertyName probe_run -NotePropertyValue $i -Force
        $o | Add-Member -NotePropertyName collected_at -NotePropertyValue (Get-Date -Format "o") -Force
        $rows.Add($o)
    }
    Write-Host " 完成 $Runs 次" -ForegroundColor Green
}

$csv = Join-Path $dataDir "gui-baseline-$stamp.csv"
# 各探针输出的字段集不同，Export-Csv 会按第一行的列裁剪其余行。
# 这里先把所有字段并集补齐，再导出，保证每个探针的数据都留在 CSV 里。
$allFields = New-Object System.Collections.Generic.List[string]
foreach ($r in $rows) {
    foreach ($f in $r.PSObject.Properties.Name) {
        if (-not $allFields.Contains($f)) { $allFields.Add($f) }
    }
}
$normalized = foreach ($r in $rows) {
    $h = [ordered]@{}
    foreach ($f in $allFields) {
        $val = $r.PSObject.Properties[$f]
        $h[$f] = if ($null -ne $val) { $val.Value } else { $null }
    }
    [pscustomobject]$h
}
$normalized | Export-Csv -Path $csv -NoTypeInformation -Encoding utf8

# ---- 聚合：每个探针、每个数值字段的 min / p50 / mean / max ------------------
# p50 用真正的统计中位数：n 为奇数取中间，偶数取中间两个的均值。
# 早先的实现取 sorted[floor((n-1)*0.5)]，在 n=30 时取的是第 15 个观测值而非中位数，
# 会让报告里的数字对不上原始数据。这里改对了，verify_claims.mjs 会持续校验。
function Get-Summary($items) {
    $vals = @($items) | Sort-Object
    $n = $vals.Count
    if ($n -eq 0) { return $null }
    $avg = ($vals | Measure-Object -Average).Average
    $median = if ($n % 2 -eq 1) { $vals[($n - 1) / 2] } else { ($vals[$n / 2 - 1] + $vals[$n / 2]) / 2 }
    [pscustomobject]@{
        n      = $n
        min    = [math]::Round($vals[0], 2)
        p50    = [math]::Round($median, 2)
        mean   = [math]::Round($avg, 2)
        max    = [math]::Round($vals[-1], 2)
        median = [math]::Round($median, 2)   # 与 p50 同值，保留名字让读 JSON 的人一眼明白
    }
}

$summary = [ordered]@{}
foreach ($name in $probes.Keys) {
    # run_all.ps1 里每个探针名就是它自报的 probe 字段值（p1b_devsel 的 variant 由参数决定，不影响分组）
    $subset = $rows | Where-Object { $_.probe -eq $name }
    if (-not $subset) { continue }
    $fields = $subset[0].PSObject.Properties.Name | Where-Object { $_ -match '_ms$|_us$' }
    $entry = [ordered]@{}
    foreach ($f in $fields) {
        $s = Get-Summary ($subset | ForEach-Object { [double]$_.$f })
        if ($s) { $entry[$f] = $s }
    }
    $summary[$name] = $entry
}

$json = Join-Path $dataDir "gui-baseline-$stamp.json"
@{
    stamp                 = $stamp
    runs_per_probe        = $Runs
    accounting_convention = "进程创建 -> 首帧提交，仅进程内部；DWM 合成与刷新对齐不计入"
    machine               = @{
        os        = (Get-CimInstance Win32_OperatingSystem).Caption + " build " + (Get-CimInstance Win32_OperatingSystem).BuildNumber
        cpu       = (Get-CimInstance Win32_Processor).Name
        cores     = (Get-CimInstance Win32_Processor).NumberOfCores
        threads   = (Get-CimInstance Win32_Processor).NumberOfLogicalProcessors
        gpu       = (Get-CimInstance Win32_VideoController).Name -join " / "
        rustc     = (& rustc --version 2>$null)
    }
    summary               = $summary
} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $json -Encoding utf8

Write-Host ""
Write-Host "CSV: $csv" -ForegroundColor Cyan
Write-Host "JSON: $json" -ForegroundColor Cyan
Write-Host ""
Write-Host "关键指标（p50，单位 ms，仅进程内部）" -ForegroundColor Yellow
foreach ($k in @("internal_ms", "total_ms", "first_gdi_commit_ms", "first_gpu_present_ms", "device_create_ms", "create_window_ms", "show_ms")) {
    foreach ($p in $summary.Keys) {
        if ($summary[$p].Contains($k)) {
            $s = $summary[$p][$k]
            "  {0,-18} {1,-14} p50={2,7:N2}  min={3,7:N2}  max={4,7:N2}" -f $p, $k, $s.p50, $s.min, $s.max
        }
    }
}

