param([string]$Out = "F:\srcs\ProjectDocs\.hidden\chrome-screen.png")
Add-Type @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Drawing;
public class Shot4 {
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a,int x,int y,int cx,int cy,uint f);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool InvalidateRect(IntPtr h, IntPtr r, bool erase);
  [DllImport("user32.dll")] public static extern bool UpdateWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool RedrawWindow(IntPtr h, IntPtr r, IntPtr hrgn, uint flags);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int left, top, right, bottom; }
  public static string Find(uint target) {
    string found = null;
    EnumWindows((h, p) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid != target || !IsWindowVisible(h)) return true;
      var sb = new System.Text.StringBuilder(400);
      GetWindowTextW(h, sb, 400);
      // 只要**我们自己**的窗口：标题以 `ProjectDocs` 开头（不是 exe 路径那条）。
      // 未保存时标题是 `* ProjectDocs — …`，先去掉前导 `* ` 再判。
      if (!sb.ToString().TrimStart('*', ' ').StartsWith("ProjectDocs")) return true;
      RECT r; GetWindowRect(h, out r);
      if (r.right-r.left > 400 && r.bottom-r.top > 300) found = h.ToInt64().ToString();
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
[void][Shot4]::SetProcessDpiAwarenessContext([IntPtr](-4))
$p = Get-Process *editor* -EA SilentlyContinue | Where-Object { -not $_.HasExited } | Select-Object -First 1
if (-not $p) { throw "没有运行中的 editor" }
$s = [Shot4]::Find([uint32]$p.Id)
if (-not $s) { throw "找不到窗口" }
$h = [IntPtr][int64]$s
[void][Shot4]::SetForegroundWindow($h)
[void][Shot4]::SetWindowPos($h, [IntPtr](-1), 120, 80, 0, 0, 0x41)
Start-Sleep -Milliseconds 400
# 强制整窗重绘：RDW_INVALIDATE|RDW_UPDATENOW|RDW_ALLCHILDREN|RDW_FRAME
[void][Shot4]::RedrawWindow($h, [IntPtr]::Zero, [IntPtr]::Zero, 0x1 -bor 0x100 -bor 0x80 -bor 0x400)
Start-Sleep -Milliseconds 800
$wr = New-Object Shot4+RECT; [void][Shot4]::GetWindowRect($h, [ref]$wr)
$cr = New-Object Shot4+RECT; [void][Shot4]::GetClientRect($h, [ref]$cr)
$dpi = [Shot4]::GetDpiForWindow($h)
Write-Output ("window={0}x{1} client={2}x{3} dpi={4} at ({5},{6})" -f `
  ($wr.right-$wr.left),($wr.bottom-$wr.top),($cr.right-$cr.left),($cr.bottom-$cr.top),$dpi,$wr.left,$wr.top)
$w = $wr.right-$wr.left; $ht = $wr.bottom-$wr.top
$bmp = New-Object System.Drawing.Bitmap $w, $ht
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($wr.left, $wr.top, 0, 0, (New-Object System.Drawing.Size $w, $ht))
$g.Dispose()
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Write-Output "saved $Out"
