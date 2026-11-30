# 对照实验：**在别的程序里**（Windows 记事本）试当前输入法能不能打出中文。
#
# 目的
# ----
# 判断「豆包打不进字」是**本编辑器**的问题，还是豆包在这台机器上**对任何程序**都不行。
# 记事本是微软自己的 TSF 应用（WinUI，内部用 TSF 收键），与本编辑器毫无关系。
#
# 为什么用记事本 + `SendInput` 真按键
#   `PostMessage` 那种投递绕开输入法，测不出输入法行为；记事本也不属于我们，可以直接
#   用真按键。焦点用三道门抢（与 `drive-keys.ps1` 同一套手法）。
#
# 为什么找窗口要**按标题**而不是按 PID
#   Windows 11 的记事本会把文档交给**另一个**进程去显示（实测启动的 pid 是 A、
#   真正有窗口的是 B），按 pid 找会空手而归。
param(
    [string]$Out = '',
    [int]$Switches = 0,
    [string]$Keys = 'nihao '
)

$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class Probe {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, IntPtr e);
    [DllImport("user32.dll")] public static extern IntPtr GetKeyboardLayout(uint tid);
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
    public static string Layout() { return String.Format("0x{0:x8}", GetKeyboardLayout(0).ToInt64()); }
    public static IntPtr FindByTitle(string part) {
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

if (-not $Out) { $Out = Join-Path (Get-Location) '.pdc-tmp\ime\other-app.txt' }
$doc = [System.IO.Path]::ChangeExtension($Out, '.txt')
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Out) | Out-Null
[System.IO.File]::WriteAllText($doc, "probe-start`n", (New-Object System.Text.UTF8Encoding $false))

Get-Process notepad -ErrorAction SilentlyContinue | ForEach-Object { $_.Kill() }
Start-Sleep -Milliseconds 400
$null = Start-Process notepad.exe -ArgumentList $doc -PassThru `
    -RedirectStandardOutput ([System.IO.Path]::ChangeExtension($Out, '.out.txt')) `
    -RedirectStandardError ([System.IO.Path]::ChangeExtension($Out, '.err.txt'))

$hwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 24; $i++) {
    Start-Sleep -Milliseconds 500
    $hwnd = [Probe]::FindByTitle((Split-Path -Leaf $doc))
    if ($hwnd -ne [IntPtr]::Zero) { break }
}
if ($hwnd -eq [IntPtr]::Zero) { throw "记事本窗口没出现（12 秒）—— 本会话里记事本起不来，实验无效" }

[Probe]::Nudge()
$null = [Probe]::SetForegroundWindow($hwnd)
[Probe]::SwitchToThisWindow($hwnd, $true)
Start-Sleep -Milliseconds 800
if ([Probe]::GetForegroundWindow() -ne $hwnd) { throw "记事本没能拿到前台焦点，为安全起见不发按键" }

if ($Switches -gt 0) {
    for ($n = 0; $n -lt $Switches; $n++) {
        [Probe]::Chord(0x5B, 0x20)   # Win+Space
        Start-Sleep -Milliseconds 500
    }
}
$layout = [Probe]::Layout()

foreach ($ch in $Keys.ToCharArray()) {
    $vk = [uint16]([char]::ToUpper($ch))
    [Probe]::Tap($vk)
    Start-Sleep -Milliseconds 110
}
Start-Sleep -Milliseconds 700
[Probe]::Chord(0x11, 0x53)   # Ctrl+S
Start-Sleep -Milliseconds 1200

$text = [System.IO.File]::ReadAllText($doc)
[System.IO.File]::WriteAllText($Out, "layout=$layout text=[$text]", (New-Object System.Text.UTF8Encoding $false))
Write-Output ("layout={0} text=[{1}]" -f $layout, $text.Replace("`r", '').Replace("`n", '\n'))

Get-Process notepad -ErrorAction SilentlyContinue | ForEach-Object { $_.Kill() }
