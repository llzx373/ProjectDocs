[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$Output = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$version = '0.1.0'
$manifest = Get-Content (Join-Path $repo 'Cargo.toml') -Raw
if ($manifest -match '(?m)^version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
if (-not $Output) { $Output = Join-Path $repo "dist\ProjectDocs-$version-win64-Setup.zip" }

if (-not $SkipBuild) {
    if (-not $env:HTTP_PROXY) { $env:HTTP_PROXY = 'http://127.0.0.1:7890' }
    if (-not $env:HTTPS_PROXY) { $env:HTTPS_PROXY = 'http://127.0.0.1:7890' }
    $env:CARGO_TARGET_DIR = Join-Path $repo 'target'
    & cargo build --release --bin editor
    if ($LASTEXITCODE -ne 0) { throw "cargo build 失败：$LASTEXITCODE" }
}

$editor = Join-Path $repo 'target\release\editor.exe'
if (-not (Test-Path $editor)) { throw "找不到 $editor" }
$packageName = "ProjectDocs-$version-win64-Setup"
$packageDir = Join-Path $repo "dist\$packageName"
Remove-Item $packageDir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $packageDir | Out-Null
Copy-Item $editor (Join-Path $packageDir 'editor.exe')
Copy-Item (Join-Path $PSScriptRoot 'install.ps1') $packageDir
Copy-Item (Join-Path $PSScriptRoot 'uninstall.ps1') $packageDir
Copy-Item (Join-Path $PSScriptRoot 'install.cmd') $packageDir
Copy-Item (Join-Path $PSScriptRoot 'system.ps1') $packageDir
foreach ($name in 'install.ps1', 'uninstall.ps1', 'system.ps1') {
    $path = Join-Path $packageDir $name
    $text = [IO.File]::ReadAllText($path, [Text.Encoding]::UTF8)
    [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding($true)))
}
Set-Content (Join-Path $packageDir 'version.txt') $version -Encoding ascii

New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Output) | Out-Null
Remove-Item $Output -Force -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $packageDir '*') -DestinationPath $Output -CompressionLevel Optimal
$item = Get-Item $Output
$hash = Get-FileHash $Output -Algorithm SHA256
Write-Output "安装包目录：$packageDir"
Write-Output "ZIP 安装包：$($item.FullName)"
Write-Output "大小：$([math]::Round($item.Length / 1KB, 1)) KiB"
Write-Output "SHA256：$($hash.Hash)"
