# run_q.ps1 — 跑「自建 UI 未决问题」的实验矩阵。
#
# 与 run_all.ps1 的分工：
#   run_all.ps1  已发布的启动基线，结果冻结在 data/gui-baseline-*.json
#   run_q.ps1    调查中的开放问题，输出 data/q-<stamp>.csv / .json
#
# 覆盖的问题：
#   Q2  D3D11 链接方式（导入表预加载 vs 运行时按需）
#   Q3  winit set_visible 的成本归属（主题 / 建窗 / 可见化 / 首次初始化）
#   Q4  设备创建归因（硬件 / WARP / 并发 vs 释放后重建）
#   Q5  字形回退与首次排版（fontique+skrifa vs DirectWrite）
#   Q6  WARP 首帧 + 硬件接管能否不重建窗口
#
# 用法：pwsh -File run_q.ps1 -Runs 30

param([int]$Runs = 30)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$dataDir = Join-Path $here "..\data"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$stamp = Get-Date -Format "yyyyMMdd_HHmmss"

$matrix = [ordered]@{
    # ---- Q2：D3D11 链接方式 ----
    "q2_static"      = @{ exe = "q2_d3d11_link\target-static\release\q2_d3d11_link.exe"; args = @("--link", "static") }
    "q2_dynamic"     = @{ exe = "q2_d3d11_link\target\release\q2_d3d11_link.exe";        args = @("--link", "dynamic") }
    "q2_none"        = @{ exe = "q2_d3d11_link\target\release\q2_d3d11_link.exe";        args = @("--link", "none") }

    # ---- Q3：winit 可见化 ----
    "q3_plain"       = @{ exe = "q3_winit_show\target\release\q3_winit_show.exe"; args = @("--case", "plain") }
    "q3_gap"         = @{ exe = "q3_winit_show\target\release\q3_winit_show.exe"; args = @("--case", "gap") }
    "q3_visible"     = @{ exe = "q3_winit_show\target\release\q3_winit_show.exe"; args = @("--case", "visible") }
    "q3_dark"        = @{ exe = "q3_winit_show\target\release\q3_winit_show.exe"; args = @("--case", "dark") }
    "q3_second"      = @{ exe = "q3_winit_show\target\release\q3_winit_show.exe"; args = @("--case", "second") }

    # ---- Q4：设备创建归因 ----
    "q4_hardware"    = @{ exe = "q4_devattr\target\release\q4_devattr.exe"; args = @("--variant", "hardware") }
    "q4_warp"        = @{ exe = "q4_devattr\target\release\q4_devattr.exe"; args = @("--variant", "warp") }
    "q4_no_bgra"     = @{ exe = "q4_devattr\target\release\q4_devattr.exe"; args = @("--variant", "no_bgra") }
    "q4_unknown_gpu" = @{ exe = "q4_devattr\target\release\q4_devattr.exe"; args = @("--variant", "unknown_gpu") }

    # ---- Q5：字形回退与首次排版 ----
    "q5_fonts"       = @{ exe = "q5_fonts\target\release\q5_fonts.exe"; args = @() }
    "q5_fonts_dw"    = @{ exe = "q5_fonts\target\release\q5_fonts.exe"; args = @("--dw") }

    # ---- Q6：WARP 首帧 + 硬件接管 ----
    "q6_warp_swap"   = @{ exe = "q6_warp_swap\target\release\q6_warp_swap.exe"; args = @() }

    # ---- Q3 原生对照 ----
    "n_show"         = @{ exe = "q3b_show_internals\target\release\q3b_show_internals.exe"; args = @("--case", "plain") }
    "n_setpos"       = @{ exe = "q3b_show_internals\target\release\q3b_show_internals.exe"; args = @("--case", "setpos") }
    "n_theme"        = @{ exe = "q3b_show_internals\target\release\q3b_show_internals.exe"; args = @("--case", "theme") }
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
    # 探针可能先打印辅助行（--show 走 stderr），主结果在 stdout 最后一行 JSON
    $lines = @()
    while ($null -ne ($l = $p.StandardOutput.ReadLine())) { if ($l.Trim()) { $lines += $l } }
    $err = $p.StandardError.ReadToEnd()
    [void]$p.WaitForExit()
    if ($lines.Count -eq 0) { throw "探针 $exe 无输出。stderr: $err" }
    return ($lines[-1] | ConvertFrom-Json)
}

$rows = New-Object System.Collections.Generic.List[object]
foreach ($name in $matrix.Keys) {
    $spec = $matrix[$name]
    $exe = Join-Path $here $spec.exe
    if (-not (Test-Path $exe)) { Write-Warning "跳过 $name：找不到 $exe"; continue }
    Write-Host "采集 $name ..." -NoNewline
    $ok = 0
    for ($i = 1; $i -le $Runs; $i++) {
        try { $o = Invoke-Probe $exe $spec.args } catch { Write-Warning " $name #$i 失败: $_"; continue }
        $o | Add-Member -NotePropertyName case -NotePropertyValue $name -Force
        $o | Add-Member -NotePropertyName run -NotePropertyValue $i -Force
        $o | Add-Member -NotePropertyName collected_at -NotePropertyValue (Get-Date -Format "o") -Force
        $rows.Add($o); $ok++
    }
    Write-Host " $ok/$Runs" -ForegroundColor Green
}

# 字段并集后导出
$allFields = New-Object System.Collections.Generic.List[string]
foreach ($r in $rows) { foreach ($f in $r.PSObject.Properties.Name) { if (-not $allFields.Contains($f)) { $allFields.Add($f) } } }
$norm = foreach ($r in $rows) {
    $h = [ordered]@{}
    foreach ($f in $allFields) { $v = $r.PSObject.Properties[$f]; $h[$f] = if ($null -ne $v) { $v.Value } else { $null } }
    [pscustomobject]$h
}
$csv = Join-Path $dataDir "q-$stamp.csv"
$norm | Export-Csv -Path $csv -NoTypeInformation -Encoding utf8

function Get-Summary($items) {
    $v = @($items | Where-Object { $_ -ne $null -and $_ -ne "" }) | ForEach-Object { [double]$_ } | Sort-Object
    $n = $v.Count
    if ($n -eq 0) { return $null }
    $med = if ($n % 2 -eq 1) { $v[($n - 1) / 2] } else { ($v[$n / 2 - 1] + $v[$n / 2]) / 2 }
    [pscustomobject]@{ n = $n; min = [math]::Round($v[0], 2); p50 = [math]::Round($med, 2)
                       mean = [math]::Round((($v | Measure-Object -Average).Average), 2); max = [math]::Round($v[-1], 2) }
}

$summary = [ordered]@{}
foreach ($name in $matrix.Keys) {
    $sub = $rows | Where-Object { $_.case -eq $name }
    if (-not $sub) { continue }
    $entry = [ordered]@{}
    foreach ($f in ($sub[0].PSObject.Properties.Name | Where-Object { $_ -match '_ms$' })) {
        $s = Get-Summary ($sub | ForEach-Object { $_.PSObject.Properties[$f].Value })
        if ($s) { $entry[$f] = $s }
    }
    $summary[$name] = $entry
}

$json = Join-Path $dataDir "q-$stamp.json"
@{
    stamp = $stamp; runs = $Runs
    accounting_convention = "进程创建 -> 首帧提交/可见，仅进程内部"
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

# 关键指标：逐项打印，避免把字段名写成超长一行而破坏语法
$fields = @(
    "gdi_to_commit_ms", "to_device_ready_ms",
    "device_create_ms", "device_create_2nd_ms", "device_create_after_release_ms", "dll_load_ms",
    "collection_ms", "query_ms", "parse_ms", "directwrite_ms", "total_ms",
    "warp_device_ms", "warp_swapchain_ms", "warp_total_ms",
    "hw_device_ms", "hw_swapchain_ms", "hw_total_ms",
    "to_warp_first_frame_ms", "to_hw_first_frame_ms",
    "window_create_ms", "pre_show_gap_ms", "set_visible_call_ms", "to_visible_ms",
    "second_window_set_visible_ms", "show_ms", "theme_ms", "dwm_ms"
)
Write-Host "关键指标（p50 / min / max，ms）" -ForegroundColor Yellow
foreach ($f in $fields) {
    foreach ($c in $summary.Keys) {
        if ($summary[$c].Contains($f)) {
            $s = $summary[$c][$f]
            "  {0,-14} {1,-30} p50={2,8:N2}  min={3,8:N2}  max={4,8:N2}" -f $c, $f, $s.p50, $s.min, $s.max
        }
    }
}
