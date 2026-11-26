# 修复验证：最大化 / 还原之后的「侧栏一屏几行」是否跟着新尺寸刷新。
#
# 用法：pwsh research/phase-6/verify-refresh.ps1 -Exe <editor.exe> -Tag <名字>
# 流程：开窗口（带侧栏）→ 拉到 1000x620 → 读 rows_drawn
#       → 最大化 → 读 rows_drawn + 截图 → 还原 → 读 rows_drawn + 截图 → 关窗
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Tag,
    [string]$Chrome = 'modern'
)
$ErrorActionPreference = 'Stop'
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public class Win {
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a,int x,int y,int cx,int cy,uint f);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int left, top, right, bottom; }
  public static string Find(uint target) {
    string found = null;
    EnumWindows((h, p) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid != target || !IsWindowVisible(h)) return true;
      var sb = new StringBuilder(400);
      GetWindowTextW(h, sb, 400);
      if (!sb.ToString().TrimStart('*', ' ').StartsWith("ProjectDocs")) return true;
      RECT r; GetWindowRect(h, out r);
      if (r.right-r.left > 300 && r.bottom-r.top > 200) found = h.ToInt64().ToString();
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
# 物理像素坐标：与 editor 的 per-monitor-v2 一致，否则 CopyFromScreen 会截错区域。
[void][Win]::SetProcessDpiAwarenessContext([IntPtr](-4))
Add-Type -AssemblyName System.Drawing
function Shot([IntPtr]$h, [string]$out) {
    $wr = New-Object Win+RECT; [void][Win]::GetWindowRect($h, [ref]$wr)
    $w = $wr.right-$wr.left; $ht = $wr.bottom-$wr.top
    $bmp = New-Object System.Drawing.Bitmap $w, $ht
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($wr.left, $wr.top, 0, 0, (New-Object System.Drawing.Size $w, $ht))
    $g.Dispose(); $bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
    Write-Output "shot=$out ($w x $ht)"
}
function LastRows([string]$path) {
    if (-not (Test-Path $path)) { return '?' }
    $m = Select-String -Path $path -Pattern 'tree: rows_drawn=(\d+)' | Select-Object -Last 1
    if ($m) { return $m.Matches[0].Groups[1].Value } else { return '?' }
}
function LastClient([IntPtr]$h) {
    $cr = New-Object Win+RECT; [void][Win]::GetClientRect($h, [ref]$cr)
    return "$($cr.right)x$($cr.bottom)"
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tmp = Join-Path $repo '.pdc-tmp'
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$log = Join-Path $tmp "$Tag-tree.log"
$outLog = Join-Path $tmp "$Tag-out.log"
Remove-Item $log, $outLog -ErrorAction SilentlyContinue
$file = Join-Path $repo 'crates\shell\src\main.rs'
$before = Get-Date
# 走 cmd 并把 **stdout 也** 重定向：`console::plan` 只看 stdout 的类型 ——
# stdout 是控制台时它会 AttachConsole 并把 stdout/stderr 一起换成 CONOUT$，
# 把我们的 `2> log` 覆盖掉。stdout 指向磁盘文件时判据是 `Disk` → `Keep`，
# 两条重定向都原样保留。
$extra = if ($Chrome -ne 'modern') { " --chrome=$Chrome" } else { '' }
$cmdLine = "set PDC_DEBUG_TREE=1&& `"$Exe`" `"$file`" --open-sidebar$extra >`"$outLog`" 2>`"$log`""
$cmd = Start-Process -FilePath $env:ComSpec -ArgumentList '/c', $cmdLine -PassThru -WindowStyle Hidden

$procName = [System.IO.Path]::GetFileNameWithoutExtension($Exe)
$proc = $null
for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 100
    $cand = Get-Process $procName -ErrorAction SilentlyContinue |
        Where-Object { $_.StartTime -ge $before.AddSeconds(-2) } |
        Select-Object -Last 1
    if ($cand) { $proc = $cand; break }
}
if (-not $proc) { if (-not $cmd.HasExited) { $cmd.Kill() }; throw "找不到 $Tag 的 editor 进程" }

$hwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 100
    $s = [Win]::Find([uint32]$proc.Id)
    if ($s) { $hwnd = [IntPtr][int64]$s; break }
}
if ($hwnd -eq [IntPtr]::Zero) { if (-not $proc.HasExited) { $proc.Kill() }; throw "找不到 $Tag 的窗口" }
[void][Win]::SetForegroundWindow($hwnd)
Start-Sleep -Milliseconds 300

# ① 小窗（物理像素：200% 下 2000x1240 = 逻辑 1000x620）
[void][Win]::SetWindowPos($hwnd, [IntPtr]::Zero, 200, 160, 2000, 1240, 0x14)
Start-Sleep -Milliseconds 700
$smallClient = LastClient $hwnd
$rowsSmall = LastRows $log

# ② 最大化
[void][Win]::ShowWindow($hwnd, 3)  # SW_MAXIMIZE
Start-Sleep -Milliseconds 1200
$maxClient = LastClient $hwnd
$rowsMax = LastRows $log
Shot $hwnd (Join-Path $tmp "$Tag-maximized.png")

# ③ 还原
[void][Win]::ShowWindow($hwnd, 9)  # SW_RESTORE
Start-Sleep -Milliseconds 1200
$restoredClient = LastClient $hwnd
$rowsRestored = LastRows $log
Shot $hwnd (Join-Path $tmp "$Tag-restored.png")

Write-Output "tag=$Tag small=$smallClient rows=$rowsSmall max=$maxClient rows=$rowsMax restored=$restoredClient rows=$rowsRestored dpi=$([Win]::GetDpiForWindow($hwnd))"
[void][Win]::PostMessageW($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)  # WM_CLOSE
Start-Sleep -Milliseconds 900
if (-not $proc.HasExited) { $proc.Kill() }
if (-not $cmd.HasExited) { $cmd.Kill() }

