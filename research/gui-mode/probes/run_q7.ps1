# run_q7.ps1 — 「帧先画好再显示」（Ghostty 手法）在 Windows 上的可行性。
#
# 只跑一组实验：两种顺序各 30 次。
#   show_first     建窗 → ShowWindow → 建 WARP 设备+链 → Present   （= 现状）
#   present_first  建窗 → 建 WARP 设备+链 → Present → ShowWindow   （Ghostty 手法）
#
# 用 run_q7.ps1 而并进 run_q.ps1 的原因：它测的是**顺序**而不是**成本分解**，
# 输出字段与 Q2–Q6 没有交集，混在一起会让那份 CSV 更难读。
#
# 用法：pwsh -File run_q7.ps1 -Runs 30

param([int]$Runs = 30)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$dataDir = Join-Path $here "..\data"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$stamp = Get-Date -Format "yyyyMMdd_HHmmss"

$exe = Join-Path $here "q7_present_before_show\target\release\q7_present_before_show.exe"
if (-not (Test-Path $exe)) { throw "找不到 $exe（先在 q7_present_before_show 目录 cargo build --release）" }

$cases = [ordered]@{
    "q7_show_first"    = "show_first"
    "q7_present_first" = "present_first"
}

function Invoke-Probe([string]$exePath, [string[]]$argv) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($exePath)
    foreach ($a in $argv) { [void]$psi.ArgumentList.Add($a) }
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = (Split-Path $exePath)
    $p = [System.Diagnostics.Process]::new()
    $p.StartInfo = $psi
    [void]$p.Start()
    $lines = @()
    while ($null -ne ($l = $p.StandardOutput.ReadLine())) { if ($l.Trim()) { $lines += $l } }
    $null = $p.StandardError.ReadToEnd()
    [void]$p.WaitForExit()
    if ($lines.Count -eq 0) { throw "探针无输出" }
    return ($lines[-1] | ConvertFrom-Json)
}

$rows = New-Object System.Collections.Generic.List[object]
foreach ($name in $cases.Keys) {
    $case = $cases[$name]
    Write-Host "采集 $name ..." -NoNewline
    $ok = 0
    for ($i = 1; $i -le $Runs; $i++) {
        try { $o = Invoke-Probe $exe @("--case", $case) } catch { Write-Warning " $name #$i 失败: $_"; continue }
        if ($o.PSObject.Properties.Name -contains 'error' -and $o.error) { Write-Warning " $name #$i error: $($o.error)"; continue }
        $o | Add-Member -NotePropertyName case -NotePropertyValue $name -Force
        $o | Add-Member -NotePropertyName run -NotePropertyValue $i -Force
        $o | Add-Member -NotePropertyName collected_at -NotePropertyValue (Get-Date -Format "o") -Force
        $rows.Add($o); $ok++
    }
    Write-Host " $ok/$Runs" -ForegroundColor Green
}

$csv = Join-Path $dataDir "q7-$stamp.csv"
$rows | Export-Csv -Path $csv -NoTypeInformation -Encoding utf8

function Get-Summary($items) {
    $v = @($items | Where-Object { $_ -ne $null -and $_ -ne "" -and "$_" -ne "NaN" }) | ForEach-Object { [double]$_ } | Sort-Object
    $n = $v.Count
    if ($n -eq 0) { return $null }
    $med = if ($n % 2 -eq 1) { $v[($n - 1) / 2] } else { ($v[$n / 2 - 1] + $v[$n / 2]) / 2 }
    [pscustomobject]@{
        n = $n; min = [math]::Round($v[0], 2); p50 = [math]::Round($med, 2)
        mean = [math]::Round((($v | Measure-Object -Average).Average), 2); max = [math]::Round($v[-1], 2)
    }
}

$summary = [ordered]@{}
foreach ($name in $cases.Keys) {
    $sub = $rows | Where-Object { $_.case -eq $name }
    if (-not $sub) { continue }
    $entry = [ordered]@{}
    foreach ($f in ($sub[0].PSObject.Properties.Name | Where-Object { $_ -match '_ms$' })) {
        $s = Get-Summary ($sub | ForEach-Object { $_.PSObject.Properties[$f].Value })
        if ($s) { $entry[$f] = $s }
    }
    # 内容可见性单独统计（布尔，不能算中位数）
    $entry["content_visible_count"] = @($sub | Where-Object { $_.content_visible }).Count
    $summary[$name] = $entry
}

$json = Join-Path $dataDir "q7-$stamp.json"
@{
    stamp = $stamp; runs = $Runs
    accounting_convention = "建窗 -> ShowWindow 返回 或 Present 完成，仅进程内部"
    caveat = "content_visible 恒为 false 是探针未绘制所致，不代表窗口空白；详见探针文档"
    machine = @{
        os    = (Get-CimInstance Win32_OperatingSystem).Caption + " build " + (Get-CimInstance Win32_OperatingSystem).BuildNumber
        cpu   = (Get-CimInstance Win32_Processor).Name
        gpu   = (Get-CimInstance Win32_VideoController).Name -join " / "
        rustc = (& rustc --version 2>$null)
    }
    summary = $summary
} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $json -Encoding utf8

Write-Host ""
Write-Host "CSV:  $csv" -ForegroundColor Cyan
Write-Host "JSON: $json" -ForegroundColor Cyan
Write-Host ""
Write-Host "关键指标（p50 / min / max，ms）" -ForegroundColor Yellow
foreach ($f in @("total_ms","show_ms","build_before_show_ms","create_window_ms","device_ms","swapchain_ms","present_ms","factory_ms")) {
    foreach ($c in $summary.Keys) {
        if ($summary[$c].Contains($f)) {
            $s = $summary[$c][$f]
            "  {0,-18} {1,-22} p50={2,7:N2}  min={3,7:N2}  max={4,7:N2}" -f $c, $f, $s.p50, $s.min, $s.max
        }
    }
}
Write-Host ""
foreach ($c in $summary.Keys) {
    "  {0,-18} content_visible = {1}/{2}" -f $c, $summary[$c]["content_visible_count"], $Runs
}
