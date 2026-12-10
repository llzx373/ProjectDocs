[CmdletBinding()]
param(
    [switch]$Quiet,
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\ProjectDocs'),
    [string]$SandboxDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$payload = $PSScriptRoot
. (Join-Path $payload 'system.ps1')
Set-PdcSandbox $SandboxDir
$sourceEditor = Join-Path $payload 'editor.exe'
$sourceCommand = Join-Path $payload 'pdc.cmd'
$targetEditor = Join-Path $InstallDir 'editor.exe'

if (-not (Test-Path $sourceEditor)) { throw "安装包不完整：找不到 $sourceEditor" }
if (-not (Test-Path $sourceCommand)) { throw "安装包不完整：找不到 $sourceCommand" }

function Get-InstalledEditorProcess {
    Get-Process editor -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -eq $targetEditor } catch { $false }
    }
}

$running = @(Get-InstalledEditorProcess)
if ($running.Count -gt 0) {
    if ($Quiet) { throw 'ProjectDocs 正在运行。请先保存并关闭编辑器，再执行覆盖安装。' }
    Add-Type -AssemblyName System.Windows.Forms
    $answer = [System.Windows.Forms.MessageBox]::Show(
        "安装前需要关闭正在运行的 ProjectDocs。`n`n请先保存未保存的文档，点击「确定」后程序会尝试正常关闭窗口。",
        'ProjectDocs 安装程序',
        [System.Windows.Forms.MessageBoxButtons]::OKCancel,
        [System.Windows.Forms.MessageBoxIcon]::Information)
    if ($answer -ne [System.Windows.Forms.DialogResult]::OK) { exit 1 }
    foreach ($process in $running) { [void]$process.CloseMainWindow() }
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while ((@(Get-InstalledEditorProcess)).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 250
    }
    if ((@(Get-InstalledEditorProcess)).Count -gt 0) {
        throw '编辑器尚未关闭。请处理未保存文档提示并关闭窗口后重新安装。'
    }
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item $sourceEditor $targetEditor -Force
Copy-Item $sourceCommand (Join-Path $InstallDir 'pdc.cmd') -Force
Copy-Item (Join-Path $payload 'uninstall.ps1') (Join-Path $InstallDir 'uninstall.ps1') -Force
Copy-Item (Join-Path $payload 'system.ps1') (Join-Path $InstallDir 'system.ps1') -Force
$state = Get-PdcState $InstallDir
$state.path_added = Add-PdcInstallPath $InstallDir $state.path_added
$state = Register-PdcShell $targetEditor $state
Save-PdcState $InstallDir $state

$version = '0.1.7'
$versionFile = Join-Path $payload 'version.txt'
if (Test-Path $versionFile) { $version = (Get-Content $versionFile -Raw).Trim() }

$shell = New-Object -ComObject WScript.Shell
function New-Shortcut([string]$Path) {
    $shortcut = $shell.CreateShortcut($Path)
    $shortcut.TargetPath = $targetEditor
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$targetEditor,0"
    $shortcut.Save()
}

$startMenu = if ($null -ne $PdcSandbox) {
    Join-Path $PdcSandbox 'Start Menu\Programs\ProjectDocs'
} else {
    Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\ProjectDocs'
}
$desktop = if ($null -ne $PdcSandbox) {
    Join-Path $PdcSandbox 'Desktop'
} else {
    [Environment]::GetFolderPath('Desktop')
}
New-Item -ItemType Directory -Force -Path $startMenu, $desktop | Out-Null
New-Shortcut (Join-Path $startMenu 'ProjectDocs.lnk')
New-Shortcut (Join-Path $desktop 'ProjectDocs.lnk')

$powerShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$uninstallScript = Join-Path $InstallDir 'uninstall.ps1'
# **回归修复（2026-12-10）**：这里以前直接 `Set-ItemProperty HKCU:\...`，绕过了
# `Set-PdcSandbox` —— 一次沙箱验收（`installer\test-install.ps1`）就把**真实**的
# 卸载项改成了临时目录 `…\.pdc-tmp\…\installed`，于是「设置 → 应用 → 卸载」指向
# 一个已经不存在的脚本。现在全部走 `Set-PdcRegistryValue`：沙箱里它只写
# `registry.json`，真实安装才碰注册表。
$uninstallKeyPath = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectDocs'
Set-PdcRegistryValue $uninstallKeyPath DisplayName 'ProjectDocs'
Set-PdcRegistryValue $uninstallKeyPath DisplayVersion $version
Set-PdcRegistryValue $uninstallKeyPath Publisher 'ProjectDocs'
Set-PdcRegistryValue $uninstallKeyPath DisplayIcon $targetEditor
Set-PdcRegistryValue $uninstallKeyPath InstallLocation $InstallDir
Set-PdcRegistryValue $uninstallKeyPath UninstallString "`"$powerShell`" -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScript`""
Set-PdcRegistryValue $uninstallKeyPath QuietUninstallString "`"$powerShell`" -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScript`" -Quiet"
Set-PdcRegistryValue $uninstallKeyPath NoModify '1' -Kind DWord
Set-PdcRegistryValue $uninstallKeyPath NoRepair '1' -Kind DWord
Set-PdcRegistryValue $uninstallKeyPath EstimatedSize ([string][math]::Ceiling((Get-Item $targetEditor).Length / 1KB)) -Kind DWord

Write-Output "ProjectDocs $version 已安装到：$InstallDir"
if (-not $Quiet) {
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show(
        "安装完成。`n`n已关联常见文本和代码文件，并创建开始菜单和桌面 ProjectDocs 快捷方式。以后重复运行安装程序即可覆盖升级。",
        'ProjectDocs 安装程序',
        [System.Windows.Forms.MessageBoxButtons]::OK,
        [System.Windows.Forms.MessageBoxIcon]::Information)
}
