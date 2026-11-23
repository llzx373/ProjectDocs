# 截取 ProjectDocs 窗口的**指定行**（R5 肉眼验收用）。
#
# 与 shot.ps1 的区别：那个只截「刚打开」的画面；R5 要证明的是**能跳到别处**，
# 所以这里先用 `--goto-line N` 把窗口导到第 N 行，再截。
#
# `--goto-line` 走的就是 `Ctrl+G` 那条路径（`ScrollRequest::ToLine`），
# 所以截出来的图能同时证明「跳转到行可用」与「状态栏行号正确」。
#
# 为什么截**主屏**而不是窗口本身：与 shot.ps1 同一个理由 —— 要证明的是
# 「用户真的在屏幕上看到了这些字」，`PrintWindow` 在某些合成路径下拿不到真实像素。
param(
    [Parameter(Mandatory = $true)]
    [string]$Line,
    [Parameter(Mandatory = $true)]
    [string]$Out,
    [string]$File = 'benchdata\s1g.bin',
    [int]$WaitMs = 2500,
    [string]$EditorExe = '',
    # 额外给 editor 的参数（例如 `--no-index`）
    [string[]]$ExtraArgs = @()
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $EditorExe) {
    $EditorExe = Join-Path $repoRoot 'target\release\editor.exe'
}
$target = if (Test-Path $File) { (Resolve-Path $File).Path } else { Join-Path $repoRoot $File }
$outPath = if ([System.IO.Path]::IsPathRooted($Out)) { $Out } else { Join-Path $repoRoot $Out }

$argList = @()
if ($Line -eq 'end') { $argList += @('--goto-end') } else { $argList += @('--goto-line', $Line) }
$argList += $ExtraArgs
$argList += $target

Write-Output ("launch: {0} {1}" -f $EditorExe, ($argList -join ' '))
$proc = Start-Process -FilePath $EditorExe -ArgumentList $argList -PassThru

# 等窗口出现且索引就绪（索引在 1 GiB 上约 200 ms，2.5 s 有充足余量）。
Start-Sleep -Milliseconds $WaitMs

$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$gfx = [System.Drawing.Graphics]::FromImage($bmp)
$gfx.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
$gfx.Dispose()
$bmp.Dispose()

if (-not $proc.HasExited) { $proc.CloseMainWindow() | Out-Null }
Start-Sleep -Milliseconds 300
if (-not $proc.HasExited) { $proc.Kill() }

$info = Get-Item $outPath
Write-Output ("saved={0} bytes={1} screen={2}x{3}" -f $info.FullName, $info.Length, $bounds.Width, $bounds.Height)
