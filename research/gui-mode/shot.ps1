# 截取 ProjectDocs 窗口（R2 肉眼验收用）。
#
# 做法：后台启动 editor → 等 800 ms（远大于 T1，确保首帧已提交）→ 用
# System.Drawing 的 CopyFromScreen 截主屏 → 存 PNG。
#
# 为什么截**主屏**而不是窗口本身：本需求要证明的是「窗口真的出现在桌面上、
# 中文没有变成豆腐块、状态栏文字正确」。截窗口区域会用 PrintWindow，
# 那在某些合成路径下拿不到真实像素；截屏幕是用户真正看到的东西。
param(
    [string]$File = 'benchdata\s1g.bin',
    [string]$Out = '',
    [int]$WaitMs = 800,
    [string]$EditorExe = ''
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $EditorExe) {
    $EditorExe = Join-Path $repoRoot 'target\release\editor.exe'
}
if (-not $Out) {
    $stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
    $Out = Join-Path $repoRoot "research\gui-mode\data\shots\r2-window-$stamp.png"
}

$target = if (Test-Path $File) { (Resolve-Path $File).Path } else { Join-Path $repoRoot $File }

$proc = Start-Process -FilePath $EditorExe -ArgumentList @($target) -PassThru
Start-Sleep -Milliseconds $WaitMs

$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$gfx = [System.Drawing.Graphics]::FromImage($bmp)
$gfx.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$gfx.Dispose()
$bmp.Dispose()

# 立刻收掉窗口，避免残留进程影响下一次截图。
if (-not $proc.HasExited) { $proc.CloseMainWindow() | Out-Null }
Start-Sleep -Milliseconds 200
if (-not $proc.HasExited) { $proc.Kill() }

$info = Get-Item $Out
Write-Output ("saved={0} bytes={1} screen={2}x{3} pid={4}" -f $info.FullName, $info.Length, $bounds.Width, $bounds.Height, $proc.Id)
