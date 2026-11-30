param(
    [string]$VcVars = "F:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
if (-not (Test-Path $VcVars)) {
    $candidates = Get-ChildItem 'F:\Program Files\Microsoft Visual Studio' -Recurse -Filter vcvars64.bat |
        Where-Object { $_.FullName -match '\\VC\\Auxiliary\\Build\\' } |
        Sort-Object FullName -Descending
    if (-not $candidates) { throw '找不到 vcvars64.bat' }
    $VcVars = $candidates[0].FullName
}
$bat = Join-Path $here '_build_tmp.bat'
$lines = @(
    '@echo off',
    "call `"$VcVars`" >nul 2>&1",
    'if errorlevel 1 (echo vcvars initialization failed & exit /b 1)',
    "cd /d `"$here`"",
    'cl /nologo /O2 /MT /GL /DNDEBUG /W3 /EHsc /utf-8 /DUNICODE /D_UNICODE main.cpp /Fe:imm_msg.exe /link /LTCG imm32.lib user32.lib gdi32.lib kernel32.lib',
    'exit /b %errorlevel%'
)
Set-Content -LiteralPath $bat -Value $lines -Encoding ascii
& cmd /c "`"$bat`""
$code = $LASTEXITCODE
Remove-Item $bat -Force -ErrorAction SilentlyContinue
if ($code -ne 0) { throw "编译失败：$code" }
Write-Output "构建完成：$(Join-Path $here 'imm_msg.exe')"
