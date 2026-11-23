# run_gdi.ps1 — 跑「GDI / GDI+ 能不能用」的实验矩阵。
#
# 与 run_all.ps1 / run_q.ps1 的分工：
#   run_all.ps1  第一阶段的启动基线（冻结）
#   run_q.ps1    第一/二/三阶段的开放问题（Q2–Q6）
#   run_gdi.ps1  本阶段：GDI 与 GDI+ 文字路径（R1–R6）
#
# 口径不变：**进程创建 → 首帧提交，只算进程内部。**
#
# 用法：pwsh -File run_gdi.ps1 -Runs 30

param([int]$Runs = 30)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$dataDir = Join-Path $here "..\data"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$stamp = Get-Date -Format "yyyyMMdd_HHmmss"

$exe = "p2_gdiplus\target\release\p2_gdiplus.exe"

$matrix = [ordered]@{
    # R1 首帧四条组合：谁在画、谁在清
    "r1_gdi_gdi"         = @{ args = @("--case", "frames", "--backend", "gdi",    "--clear", "gdi") }
    "r1_gdi_gdiplus"     = @{ args = @("--case", "frames", "--backend", "gdi",    "--clear", "gdiplus") }
    "r1_gdiplus_gdi"     = @{ args = @("--case", "frames", "--backend", "gdiplus","--clear", "gdi") }
    "r1_gdiplus_gdiplus" = @{ args = @("--case", "frames", "--backend", "gdiplus","--clear", "gdiplus") }

    # R2–R6 文字与排版（GDI vs GDI+ vs DirectWrite）
    "r2_text"            = @{ args = @("--case", "text") }
    "r3_layout_dw"       = @{ args = @("--case", "layout") }

    # R6 格式探测：GDI+ 读一个 10 KB 纯文本要多久
    "r6_probe"           = @{ args = @("--case", "probe") }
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
    if ($lines.Count -eq 0) { throw "探针无输出：$exePath $($argv -join ' ')" }
    return ($lines[-1] | ConvertFrom-Json)
}

$rows = New-Object System.Collections.Generic.List[object]
$exePath = Join-Path $here $exe
if (-not (Test-Path $exePath)) { throw "找不到 $exePath（先在 p2_gdiplus 目录 cargo build --release）" }

foreach ($name in $matrix.Keys) {
    $spec = $matrix[$name]
    Write-Host "采集 $name ..." -NoNewline
    $ok = 0
    for ($i = 1; $i -le $Runs; $i++) {
        try { $o = Invoke-Probe $exePath $spec.args } catch { Write-Warning " $name #$i 失败: $_"; continue }
        if ($o.PSObject.Properties.Name -contains 'error') { Write-Warning " $name #$i 返回 error: $($o.error)"; continue }
        $o | Add-Member -NotePropertyName case -NotePropertyValue $name -Force
        $o | Add-Member -NotePropertyName run -NotePropertyValue $i -Force
        $o | Add-Member -NotePropertyName collected_at -NotePropertyValue (Get-Date -Format "o") -Force
        $rows.Add($o); $ok++
    }
    Write-Host " $ok/$Runs" -ForegroundColor Green
}

# 字段并集后导出 CSV
$allFields = New-Object System.Collections.Generic.List[string]
foreach ($r in $rows) { foreach ($f in $r.PSObject.Properties.Name) { if (-not $allFields.Contains($f)) { $allFields.Add($f) } } }
$norm = foreach ($r in $rows) {
    $h = [ordered]@{}
    foreach ($f in $allFields) { $v = $r.PSObject.Properties[$f]; $h[$f] = if ($null -ne $v) { $v.Value } else { $null } }
    [pscustomobject]$h
}
$csv = Join-Path $dataDir "gdi-$stamp.csv"
$norm | Export-Csv -Path $csv -NoTypeInformation -Encoding utf8

# p50 用真中位数（与 run_all.ps1 的修正保持一致）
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
foreach ($name in $matrix.Keys) {
    $sub = $rows | Where-Object { $_.case -eq $name }
    if (-not $sub) { continue }
    $entry = [ordered]@{}
    foreach ($f in ($sub[0].PSObject.Properties.Name | Where-Object { $_ -match '_ms$|_px$|_count$|_bytes$|_points$' })) {
        $s = Get-Summary ($sub | ForEach-Object { $_.PSObject.Properties[$f].Value })
        if ($s) { $entry[$f] = $s }
    }
    $summary[$name] = $entry
}

$json = Join-Path $dataDir "gdi-$stamp.json"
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

$fields = @(
    "internal_ms", "clear_ms", "text_draw_ms", "show_ms", "dwm_flush_ms",
    "gdip_startup_ms", "gdip_get_graphics_ms", "gdip_get_graphics_hr",
    "gdi_font_ms", "gdi_first_draw_ms", "gdi_measure_ms", "text_width_px",
    "gdi_batch_opaque_ms", "gdi_batch_200_lines_ms", "gdi_batch_drawtext_block_ms",
    "gdi_glyph_outline_gray8_ms", "gdi_glyph_outline_gray8_bytes", "gdi_glyph_outline_native_bytes",
    "gdip_enum_families_ms", "gdip_family_count", "gdip_family_by_name_ms", "gdip_bitmap_gc_ms",
    "gdip_font_create_ms", "gdip_first_drawstring_ms", "gdip_batch_200_drawstring_ms",
    "gdip_addstring_path_ms", "gdip_path_points",
    "dwrite_factory_ms", "dwrite_create_text_format_ms", "dwrite_create_text_layout_ms", "dwrite_layout_total_ms",
    "gdip_isavailable_text_ms", "gdip_isavailable_text_hr",
    "gdip_isavailable_bin_ms", "gdip_isavailable_bin_hr"
)
Write-Host "关键指标（p50 / min / max）" -ForegroundColor Yellow
foreach ($f in $fields) {
    foreach ($c in $summary.Keys) {
        if ($summary[$c].Contains($f)) {
            $s = $summary[$c][$f]
            "  {0,-22} {1,-30} p50={2,9:N3}  min={3,9:N3}  max={4,9:N3}" -f $c, $f, $s.p50, $s.min, $s.max
        }
    }
}
