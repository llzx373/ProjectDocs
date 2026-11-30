# 用**最小 TSF 宿主探针**（`tsf_min.exe`）试当前输入法能不能打出中文。
#
# 为什么需要它
# ------------
# 编辑器的日志已经能看出「输入法调了哪些存储方法」，但如果要判断「是不是我们的宿主
# 写法有问题」，就得有一个**与本编辑器无关的最小宿主**当参照物。`tsf_min.exe` 就是
# 那个参照物：一个窗口 + 一段缓冲区 + 一个 `ITextStoreACP`，一百多行，照 MSDN 示例写。
#
# 三种结果各自说明一件事：
#   · 探针里能打出中文、编辑器不能 → 编辑器里多出来的东西（绘制 / 状态 / 窗口样式）挡住了；
#   · 探针里也打不出、编辑器也不能 → 问题在输入法或环境，不在宿主写法；
#   · 探针里能、编辑器也能       → 说明修复生效了。
#
# 用法：`pwsh -NoProfile -File research\gui-mode\ime-probe-tsf-min.ps1 [-Seconds 20]`
param(
    [int]$Seconds = 20,
    [string]$Probe = '',
    [string]$Out = '',
    # 发键前按几次 `Win+Space`（切输入法）。0 = 不动当前输入法。
    [int]$Switches = 0
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $Probe) { $Probe = Join-Path $repo 'target\release\tsf_min.exe' }
if (-not (Test-Path $Probe)) { throw "找不到探针：$Probe（先 cargo build --release --bin tsf_min）" }
if (-not $Out) { $Out = Join-Path $repo '.pdc-tmp\ime\tsf-min-probe.txt' }
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Out) | Out-Null
Remove-Item $Out -ErrorAction SilentlyContinue

Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class ProbeWin {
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
    public static IntPtr Find(string part) {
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

$err = [System.IO.Path]::ChangeExtension($Out, '.stderr.txt')
$stdout = [System.IO.Path]::ChangeExtension($Out, '.stdout.txt')
$proc = Start-Process -FilePath $Probe -ArgumentList @('--out', $Out, '--seconds', "$Seconds") `
    -RedirectStandardOutput $stdout -RedirectStandardError $err -PassThru

$hwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Milliseconds 400
    # 先按 pid 找（探针是单窗口进程），再退回按标题找 —— 中文标题在
    # `GetWindowTextW` 里没问题，但「窗口是否算 visible」在某些合成路径上会漏。
    $proc.Refresh()
    $hwnd = $proc.MainWindowHandle
    if ($hwnd -eq [IntPtr]::Zero) { $hwnd = [ProbeWin]::Find('TsfMinProbe') }
    if ($hwnd -ne [IntPtr]::Zero) { break }
}
if ($hwnd -eq [IntPtr]::Zero) {
    if (-not $proc.HasExited) { $proc.Kill() }
    throw "探针窗口没出现（12 秒）。日志见 $err"
}

[ProbeWin]::Nudge()
$null = [ProbeWin]::SetForegroundWindow($hwnd)
[ProbeWin]::SwitchToThisWindow($hwnd, $true)
Start-Sleep -Milliseconds 800
if ([ProbeWin]::GetForegroundWindow() -ne $hwnd) {
    if (-not $proc.HasExited) { $proc.Kill() }
    throw "探针窗口没拿到前台焦点，为安全起见不发按键"
}

if ($Switches -gt 0) {
    Add-Type -AssemblyName System.Windows.Forms
    for ($n = 0; $n -lt $Switches; $n++) {
        [ProbeWin]::Chord(0x5B, 0x20)
        Start-Sleep -Milliseconds 500
    }
}

foreach ($c in 'N', 'I', 'H', 'A', 'O') {
    [ProbeWin]::Tap([uint16][char]$c)
    Start-Sleep -Milliseconds 130
}
Start-Sleep -Milliseconds 700
[ProbeWin]::Tap(0x20)   # 空格：上屏
Start-Sleep -Milliseconds 900
[ProbeWin]::Tap(0x1B)   # Esc：让探针退出（它只看 --seconds，Esc 不影响）

if (-not $proc.HasExited) { $null = $proc.WaitForExit(($Seconds + 15) * 1000) }
if (-not $proc.HasExited) { $proc.Kill() }

$text = if (Test-Path $Out) { [System.IO.File]::ReadAllText($Out) } else { '<没有输出文件>' }
Write-Output ("探针结果: [{0}]" -f $text)
Write-Output '--- 探针日志（尾 12 行）---'
Get-Content $err -ErrorAction SilentlyContinue | Select-Object -Last 12
