[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$Output = '',
    [string]$PortableOutput = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$version = '0.1.9'
$manifest = Get-Content (Join-Path $repo 'Cargo.toml') -Raw
if ($manifest -match '(?m)^version\s*=\s*"([^"]+)"') { $version = $Matches[1] }
$dist = Join-Path $repo 'dist'
if (-not $Output) { $Output = Join-Path $dist "ProjectDocs-$version-win64-Setup.zip" }
if (-not $PortableOutput) { $PortableOutput = Join-Path $dist "ProjectDocs-$version-win64.zip" }

if (-not $SkipBuild) {
    if (-not $env:HTTP_PROXY) { $env:HTTP_PROXY = 'http://127.0.0.1:7890' }
    if (-not $env:HTTPS_PROXY) { $env:HTTPS_PROXY = 'http://127.0.0.1:7890' }
    $env:CARGO_TARGET_DIR = Join-Path $repo 'target'
    & cargo build --release --locked --bin editor
    if ($LASTEXITCODE -ne 0) { throw "cargo build 失败：$LASTEXITCODE" }
}

$editor = Join-Path $repo 'target\release\editor.exe'
if (-not (Test-Path $editor)) { throw "找不到 $editor" }
$commit = 'unknown'
$gitCommit = & git -C $repo rev-parse HEAD 2>$null
if ($LASTEXITCODE -eq 0) { $commit = "$gitCommit".Trim() }
$utf8 = New-Object Text.UTF8Encoding($false)

function Copy-PdcDocumentation([string]$Target) {
    foreach ($name in 'README.md', 'CHANGELOG.md', 'LICENSE-MIT', 'LICENSE-APACHE') {
        Copy-Item (Join-Path $repo $name) (Join-Path $Target $name)
    }
    $docs = Join-Path $Target 'docs'
    $images = Join-Path $docs 'images'
    New-Item -ItemType Directory -Force -Path $images | Out-Null
    Copy-Item (Join-Path $repo 'docs\USER-MANUAL.md') (Join-Path $docs 'USER-MANUAL.md')
    Copy-Item (Join-Path $repo 'docs\FEATURES.md') (Join-Path $docs 'FEATURES.md')
    Copy-Item (Join-Path $repo 'docs\images\*.png') $images
    $notes = Join-Path $repo "docs\RELEASE-NOTES-v$version.md"
    if (Test-Path $notes) { Copy-Item $notes (Join-Path $Target 'RELEASE-NOTES.md') }
}

function Write-PdcReleaseInfo([string]$Target) {
    $text = @"
ProjectDocs $version
Platform: Windows x64
Source: https://github.com/llzx373/ProjectDocs
Commit: $commit
Built (UTC): $([DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))

Packages:
- ProjectDocs-$version-win64.zip: portable; no registry changes.
- ProjectDocs-$version-win64-Setup.zip: per-user installer; run install.cmd.

The executables in these packages are not Authenticode-signed.
Verify the ZIP files with dist\SHA256SUMS.txt before extraction.
See docs\USER-MANUAL.md for installation, features and screenshots.
"@
    [IO.File]::WriteAllText((Join-Path $Target 'RELEASE.txt'), $text, $utf8)
}

New-Item -ItemType Directory -Force -Path $dist | Out-Null

$setupName = "ProjectDocs-$version-win64-Setup"
$setupDir = Join-Path $dist $setupName
Remove-Item $setupDir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $setupDir | Out-Null
Copy-Item $editor (Join-Path $setupDir 'editor.exe')
foreach ($name in 'install.ps1', 'uninstall.ps1', 'install.cmd', 'pdc.cmd', 'system.ps1') {
    Copy-Item (Join-Path $PSScriptRoot $name) $setupDir
}
foreach ($name in 'install.ps1', 'uninstall.ps1', 'system.ps1') {
    $path = Join-Path $setupDir $name
    $text = [IO.File]::ReadAllText($path, [Text.Encoding]::UTF8)
    [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding($true)))
}
Set-Content (Join-Path $setupDir 'version.txt') $version -Encoding ascii
Copy-PdcDocumentation $setupDir
Write-PdcReleaseInfo $setupDir

$portableName = "ProjectDocs-$version-win64"
$portableDir = Join-Path $dist $portableName
Remove-Item $portableDir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $portableDir | Out-Null
Copy-Item $editor (Join-Path $portableDir 'editor.exe')
$iconDir = Join-Path $portableDir 'assets\icons\app'
New-Item -ItemType Directory -Force -Path $iconDir | Out-Null
Copy-Item (Join-Path $repo 'assets\icons\app\app.ico') $iconDir
Copy-PdcDocumentation $portableDir
Write-PdcReleaseInfo $portableDir

foreach ($path in $Output, $PortableOutput) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
    Remove-Item $path -Force -ErrorAction SilentlyContinue
}
Compress-Archive -Path (Join-Path $setupDir '*') -DestinationPath $Output -CompressionLevel Optimal
Compress-Archive -Path $portableDir -DestinationPath $PortableOutput -CompressionLevel Optimal

$checksums = @($Output, $PortableOutput) | ForEach-Object {
    $item = Get-Item $_
    $hash = Get-FileHash $_ -Algorithm SHA256
    "$($hash.Hash.ToLowerInvariant())  $($item.Name)"
}
$checksumPath = Join-Path $dist 'SHA256SUMS.txt'
[IO.File]::WriteAllText($checksumPath, (($checksums -join "`n") + "`n"), $utf8)

Write-Output "安装包目录：$setupDir"
Write-Output "便携版目录：$portableDir"
foreach ($path in $Output, $PortableOutput, $checksumPath) {
    $item = Get-Item $path
    Write-Output "$($item.FullName)（$([math]::Round($item.Length / 1KB, 1)) KiB）"
}
Write-Output ($checksums -join "`n")
