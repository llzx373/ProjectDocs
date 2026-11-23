# collect_etw.ps1 — 采集 D3D11/DXGI 的 ETW trace（需要管理员）
#
# 用法（必须以管理员身份打开 PowerShell）：
#   pwsh -File "F:\srcs\ProjectDocs\research\gui-mode\probes\collect_etw.ps1"
#
# 产物：C:\Temp\d3d11_probe.etl

$ErrorActionPreference = "Stop"

# 前置检查
$isAdmin = (New-Object System.Security.Principal.WindowsPrincipal(
    [System.Security.Principal.WindowsIdentity]::GetCurrent()
)).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "需要管理员权限。请右键 PowerShell -> 以管理员身份运行。" -ForegroundColor Red
    exit 1
}

$etl  = "C:\Temp\d3d11_probe.etl"
$exe  = "F:\srcs\ProjectDocs\research\gui-mode\probes\cpp_devattr\cpp_devattr.exe"
$sess = "D3D11Probe"

if (-not (Test-Path $exe)) { Write-Host "找不到探针：$exe" -ForegroundColor Red; exit 1 }
New-Item -ItemType Directory -Force -Path "C:\Temp" | Out-Null
Remove-Item $etl -ErrorAction SilentlyContinue
& logman stop $sess -ets 2>$null | Out-Null

# DXGI + D3D11 用户态 provider
# DXGI GUID ca11c036-0102-4a2d-a6ad-f03cfed5d3c9
# D3D11 GUID 8dd90f1e-c2ee-4b9d-99c3-3a4e1e6b7c9f（若该 provider 未注册会报“Element not found”，脚本会继续用 DXGI）
Write-Host "启动 ETW 会话 $sess ..." -ForegroundColor Cyan
& logman create trace $sess -p "{ca11c036-0102-4a2d-a6ad-f03cfed5d3c9}" -o $etl -f bin -ets
if ($LASTEXITCODE -ne 0) { Write-Host "logman 启动失败" -ForegroundColor Red; exit 1 }

try {
    Write-Host "运行探针 3 轮（每轮 30 次设备创建）..." -ForegroundColor Cyan
    for ($i = 1; $i -le 3; $i++) {
        Write-Host "  第 $i 轮"
        & $exe 30 | Out-Null
        Start-Sleep -Milliseconds 500
    }
} finally {
    Write-Host "停止 ETW 会话 ..." -ForegroundColor Cyan
    & logman stop $sess -ets | Out-Null
}

if (Test-Path $etl) {
    $sz = [math]::Round((Get-Item $etl).Length / 1KB, 1)
    Write-Host ""
    Write-Host "完成：$etl  ($sz KB)" -ForegroundColor Green
} else {
    Write-Host "未生成 ETL" -ForegroundColor Red
    exit 1
}
