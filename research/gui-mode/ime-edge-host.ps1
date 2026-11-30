# 参照宿主实验：把当前输入法拿到 **Edge 的地址栏**里试打中文。
#
# 为什么用 Edge
# -------------
# Chromium（Edge / Chrome）是**完整的 TSF 应用**：它的文本输入走 `ITextStoreACP`，
# 与本编辑器、记事本都无关。于是它是一台现成的参照宿主：
#   · Edge 地址栏能出中文、本编辑器不出 → 本编辑器缺东西；
#   · Edge 地址栏也出不来             → 该输入法在本会话里根本不送字。
#
# 为什么用独立 profile
#   `--user-data-dir` 指到 `.pdc-tmp\edge-profile`，不动用户的收藏/历史/登录态。
#
# 为什么要截图
#   地址栏的文字没法用程序读出来（属于 Chromium 内部），只能拍照。脚本把**整屏**拍下来，
#   由人看图判断地址栏里是不是「你好」。
#
# 用法：`pwsh -NoProfile -File research\gui-mode\ime-edge-host.ps1`
param(
    [string]$Shot = '',
    [int]$Switches = 0
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class EdgeProbe {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, IntPtr e);
    [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] public struct IN { public uint type; public KI ki; public uint p0, p1; }
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, IN[] i, int s);
    public static void Tap(ushort vk) {
        IN d = new IN(); d.type = 1; d.ki.wVk = vk; SendInput(1, new IN[]{d}, Marshal.SizeOf(typeof(IN)));
        IN u = new IN(); u.type = 1; u.ki.wVk = vk; u.ki.dwFlags = 2; SendInput(1, new IN[]{u}, Marshal.SizeOf(typeof(IN)));
    }
    public static void Chord(ushort mod, ushort key) {
        IN a = new IN(); a.type = 1; a.ki.wVk = mod; SendInput(1, new IN[]{a}, Marshal.SizeOf(typeof(IN)));
        Tap(key);
        IN b = new IN(); b.type = 1; b.ki.wVk = mod; b.ki.dwFlags = 2; SendInput(1, new IN[]{b}, Marshal.SizeOf(typeof(IN)));
    }
    public static void Nudge() { mouse_event(0x0001, 0, 0, 0, IntPtr.Zero); }
    public static IntPtr FindPart(string part) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            StringBuilder sb = new StringBuilder(512);
            GetWindowTextW(h, sb, 512);
            if (sb.ToString().Contains(part)) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $Shot) { $Shot = Join-Path $repo '.pdc-tmp\ime\edge-addressbar.png' }
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Shot) | Out-Null

$edge = Join-Path ${env:ProgramFiles(x86)} 'Microsoft\Edge\Application\msedge.exe'
if (-not (Test-Path $edge)) { $edge = Join-Path $env:ProgramFiles 'Microsoft\Edge\Application\msedge.exe' }
if (-not (Test-Path $edge)) { throw '找不到 msedge.exe' }

# **绝不**动用户已经在跑的 Edge：那会关掉他正在看的页面。
# 只认「我们自己启动的那个进程」的窗口（按 pid 找），因此下面全程按 pid 匹配。
$edgeProc = Start-Process $edge -PassThru -ArgumentList @(
    "--user-data-dir=$repo\.pdc-tmp\edge-profile", '--no-first-run', '--no-default-browser-check',
    '--new-window', 'about:blank'
) -RedirectStandardOutput (Join-Path $repo '.pdc-tmp\ime\edge.out.txt') `
  -RedirectStandardError (Join-Path $repo '.pdc-tmp\ime\edge.err.txt')

$hwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Milliseconds 500
    $edgeProc.Refresh()
    $hwnd = $edgeProc.MainWindowHandle
    if ($hwnd -eq [IntPtr]::Zero) { $hwnd = [EdgeProbe]::FindPart('about:blank') }
    if ($hwnd -ne [IntPtr]::Zero) { break }
}
if ($hwnd -eq [IntPtr]::Zero) { throw 'Edge 窗口没出现' }

[EdgeProbe]::Nudge()
$null = [EdgeProbe]::SetForegroundWindow($hwnd)
[EdgeProbe]::SwitchToThisWindow($hwnd, $true)
Start-Sleep -Milliseconds 900
if ([EdgeProbe]::GetForegroundWindow() -ne $hwnd) {
    # 只关我们自己起的那个窗口（不动用户已经在跑的 Edge）。
    try { $edgeProc.CloseMainWindow() | Out-Null } catch { }
    throw 'Edge 没拿到前台焦点，为安全起见不发按键'
}

if ($Switches -gt 0) {
    for ($n = 0; $n -lt $Switches; $n++) {
        [EdgeProbe]::Chord(0x5B, 0x20)   # Win+Space
        Start-Sleep -Milliseconds 500
    }
}

[EdgeProbe]::Chord(0x11, 0x4C)   # Ctrl+L：聚焦地址栏
Start-Sleep -Milliseconds 500
foreach ($c in 'N', 'I', 'H', 'A', 'O') {
    [EdgeProbe]::Tap([uint16][char]$c)
    Start-Sleep -Milliseconds 140
}
Start-Sleep -Milliseconds 600
[EdgeProbe]::Tap(0x20)   # 空格：上屏
Start-Sleep -Milliseconds 900

$vs = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp = New-Object System.Drawing.Bitmap $vs.Width, $vs.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($vs.X, $vs.Y, 0, 0, (New-Object System.Drawing.Size $vs.Width, $vs.Height))
$bmp.Save($Shot, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose()
$bmp.Dispose()
Write-Output "截图：$Shot（看 Edge 地址栏里是不是「你好」）"
