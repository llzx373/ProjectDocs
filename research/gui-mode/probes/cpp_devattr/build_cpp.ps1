# build_cpp.ps1 — 编译 C++ 对照探针（自动初始化 MSVC 环境）
#
# 用法：pwsh -File build_cpp.ps1
# 产物：cpp_devattr.exe（静态链接 CRT，可单独分发）

param(
    [string]$VcVars = "",
    [string]$Vc = "F:\Program Files\Microsoft Visual Studio"
)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot

function Find-VcVars {
    if ($VcVars) {
        if (Test-Path $VcVars) { return (Resolve-Path $VcVars).Path }
        throw "指定的 vcvars64.bat 不存在：$VcVars"
    }
    # 在 VS 安装根下找所有 vcvars64.bat，取版本号最大的那个
    $cands = Get-ChildItem -Path $Vc -Recurse -Filter "vcvars64.bat" -ErrorAction SilentlyContinue |
             Where-Object { $_.FullName -match "\\VC\\Auxiliary\\Build\\" }
    if (-not $cands) { throw "未找到 vcvars64.bat。请用 -VcVars 指定完整路径。" }
    return ($cands | Sort-Object FullName -Descending | Select-Object -First 1).FullName
}

$vcvars = Find-VcVars
Write-Host "MSVC 环境：$vcvars" -ForegroundColor Cyan

# 写一个临时 .bat：cmd.exe 对含空格的路径 + && 组合很挑剔，
# 用批处理文件比在 PowerShell 里拼转义更可靠。
$bat = Join-Path $here "_build_tmp.bat"
$lines = @(
    '@echo off',
    "call `"$vcvars`" >nul 2>&1",
    "if errorlevel 1 (echo vcvars 初始化失败 & exit /b 1)",
    "cd /d `"$here`"",
    "cl /nologo /O2 /MT /GL /DNDEBUG /W3 /EHsc /utf-8 cpp_devattr.cpp /Fe:cpp_devattr.exe /link /LTCG d3d11.lib dxgi.lib user32.lib kernel32.lib ole32.lib",
    "exit /b %errorlevel%"
)
Set-Content -LiteralPath $bat -Value $lines -Encoding ascii

$out = cmd /c "`"$bat`"" 2>&1
$out | ForEach-Object { $_ }
$code = $LASTEXITCODE
Remove-Item $bat -Force -ErrorAction SilentlyContinue

$exe = Join-Path $here "cpp_devattr.exe"
if ((Test-Path $exe) -and $code -eq 0) {
    $sz = [math]::Round((Get-Item $exe).Length / 1KB, 1)
    Write-Host ""
    Write-Host "OK  $exe  ($sz KB)" -ForegroundColor Green
} else {
    Write-Host ""
    Write-Host "编译失败（exit=$code）" -ForegroundColor Red
    exit 1
}

