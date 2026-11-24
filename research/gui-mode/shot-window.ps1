# 截取 ProjectDocs 窗口**自身矩形**（R7 验收用）。
#
# 与 shot.ps1 的区别：那个截整个主屏 —— 本次截图期间有别的窗口抢占前台
# （浏览器把自己画在了编辑器上面），整屏截图里编辑器的状态栏被盖住了。
# 这里改成：置顶编辑器 → 读它的窗口矩形 → 只 CopyFromScreen 那一个矩形。
param(
    [string]$File = 'benchdata\s1g.bin',
    [Parameter(Mandatory = $true)][string]$Out,
    [int]$WaitMs = 2500,
    [string[]]$ExtraArgs = @()
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace W -Name U -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int cx, int cy, uint f);
[DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
public struct RECT { public int L, T, R, B; }
'@

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$exe = Join-Path $repoRoot 'target\release\editor.exe'
$target = if (Test-Path $File) { (Resolve-Path $File).Path } else { Join-Path $repoRoot $File }
$outPath = if ([System.IO.Path]::IsPathRooted($Out)) { $Out } else { Join-Path $repoRoot $Out }

$argList = @()
$argList += $ExtraArgs
$argList += $target
$proc = Start-Process -FilePath $exe -ArgumentList $argList -PassThru
Start-Sleep -Milliseconds $WaitMs
$proc.Refresh()
$h = $proc.MainWindowHandle
[W.U]::ShowWindow($h, 9) | Out-Null
[W.U]::SetWindowPos($h, [IntPtr](-1), 40, 40, 1400, 900, 0x0040) | Out-Null
[W.U]::BringWindowToTop($h) | Out-Null
[W.U]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 1200

$r = New-Object W.U+RECT
[W.U]::GetWindowRect($h, [ref]$r) | Out-Null
$w = $r.R - $r.L; $ht = $r.B - $r.T
$bmp = New-Object System.Drawing.Bitmap $w, $ht
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.L, $r.T, 0, 0, (New-Object System.Drawing.Size($w, $ht)))
$bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()

if (-not $proc.HasExited) { $proc.CloseMainWindow() | Out-Null }
Start-Sleep -Milliseconds 300
if (-not $proc.HasExited) { $proc.Kill() }
Write-Output ("saved={0} bytes={1} {2}x{3}" -f $outPath, (Get-Item $outPath).Length, $w, $ht)
