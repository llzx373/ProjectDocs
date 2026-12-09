[CmdletBinding()]
param(
    [switch]$Quiet,
    [string]$Target = '',
    [string]$SandboxDir = ''
)

if ([string]::IsNullOrWhiteSpace($Target)) { $Target = $PSScriptRoot }
. (Join-Path $PSScriptRoot 'system.ps1')
Set-PdcSandbox $SandboxDir

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$targetEditor = Join-Path $Target 'editor.exe'

function Get-InstalledEditorProcess {
    Get-Process editor -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -eq $targetEditor } catch { $false }
    }
}

$running = @(Get-InstalledEditorProcess)
if ($running.Count -gt 0) {
    if ($Quiet) { throw 'ProjectDocs 正在运行。请先保存并关闭编辑器，再卸载。' }
    Add-Type -AssemblyName System.Windows.Forms
    $answer = [System.Windows.Forms.MessageBox]::Show(
        '卸载前需要关闭 ProjectDocs。请先保存未保存的文档，然后点击「确定」。',
        '卸载 ProjectDocs',
        [System.Windows.Forms.MessageBoxButtons]::OKCancel,
        [System.Windows.Forms.MessageBoxIcon]::Information)
    if ($answer -ne [System.Windows.Forms.DialogResult]::OK) { exit 1 }
    foreach ($process in $running) { [void]$process.CloseMainWindow() }
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while ((@(Get-InstalledEditorProcess)).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 250
    }
    if ((@(Get-InstalledEditorProcess)).Count -gt 0) { throw '编辑器尚未关闭，卸载已取消。' }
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
Remove-Item (Join-Path $startMenu 'ProjectDocs.lnk') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $desktop 'ProjectDocs.lnk') -Force -ErrorAction SilentlyContinue
Remove-Item $startMenu -Force -ErrorAction SilentlyContinue
$state = Get-PdcState $Target
if ($state.path_added) { Remove-PdcInstallPath $Target }
Unregister-PdcShell $state
Remove-PdcRegistryKey 'Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectDocs'

$payloadFiles = 'editor.exe', 'pdc.cmd', 'uninstall.ps1', 'system.ps1', 'install-state.json'
if ($null -ne $PdcSandbox) {
    foreach ($name in $payloadFiles) {
        Remove-Item (Join-Path $Target $name) -Force -ErrorAction SilentlyContinue
    }
    # 不递归：目录里若还有用户文件就保留目录。
    if (@(Get-ChildItem $Target -Force -ErrorAction SilentlyContinue).Count -eq 0) {
        Remove-Item $Target -Force -ErrorAction SilentlyContinue
    }
    return
}
$removePayload = ($payloadFiles | ForEach-Object {
    $path = Join-Path $Target $_
    "if exist `"$path`" del /q `"$path`""
}) -join ' & '
$arguments = "/c ping 127.0.0.1 -n 2 >nul & $removePayload & rmdir `"$Target`""
if (-not $Quiet) {
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show(
        'ProjectDocs 已卸载。用户文档、设置和日志未删除。',
        '卸载 ProjectDocs',
        [System.Windows.Forms.MessageBoxButtons]::OK,
        [System.Windows.Forms.MessageBoxIcon]::Information)
}
Start-Process cmd.exe -WindowStyle Hidden -ArgumentList $arguments
