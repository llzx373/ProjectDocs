[CmdletBinding()]
param(
    [string]$EditorExe = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\editor.exe')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$outDir = Join-Path $PSScriptRoot 'images'
$work = Join-Path $repo '.pdc-tmp\docs-capture'
$profile = Join-Path $work 'profile'
New-Item -ItemType Directory -Force -Path $outDir, $profile | Out-Null
$settingsDir = Join-Path $profile 'ProjectDocs'
New-Item -ItemType Directory -Force -Path $settingsDir | Out-Null
[IO.File]::WriteAllText(
    (Join-Path $settingsDir 'settings.txt'),
    "version=1`npreview.engine=native`nrestore_session=false`nwindow.remember_geometry=false`n",
    [Text.UTF8Encoding]::new($false))
if (-not (Test-Path $EditorExe)) { throw "找不到 $EditorExe；请先运行 cargo build --release --bin editor" }

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class PdcShot {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT { public uint type; public KEYBDINPUT ki; public uint pad0, pad1; }
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int cx, int cy, uint f);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    public static IntPtr Find(uint target) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, p) => {
            uint pid; GetWindowThreadProcessId(h, out pid);
            if (pid == target && IsWindowVisible(h)) {
                var cls = new StringBuilder(128); GetClassNameW(h, cls, 128);
                if (cls.ToString() != "ProjectDocsMainWindow") return true;
                RECT r; GetWindowRect(h, out r);
                if (r.Right-r.Left > 500 && r.Bottom-r.Top > 400) { found = h; return false; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static void Key(ushort vk, bool down) {
        INPUT i = new INPUT(); i.type = 1; i.ki.wVk = vk; i.ki.dwFlags = down ? 0u : 2u;
        SendInput(1, new INPUT[] { i }, Marshal.SizeOf(typeof(INPUT)));
    }
    public static void Chord(IntPtr h, ushort[] mods, ushort key) {
        SetWindowPos(h, new IntPtr(-1), 0, 0, 0, 0, 0x0013);
        Nudge(); SetForegroundWindow(h); SwitchToThisWindow(h, true);
        System.Threading.Thread.Sleep(80);
        if (GetForegroundWindow() != h) throw new Exception("ProjectDocs 未获得前台焦点，拒绝发送按键");
        foreach (ushort m in mods) Key(m, true);
        System.Threading.Thread.Sleep(50);
        Key(key, true); System.Threading.Thread.Sleep(50); Key(key, false);
        foreach (ushort m in mods) Key(m, false);
        System.Threading.Thread.Sleep(180);
    }
    public static void Nudge() { mouse_event(1, 0, 0, 0, IntPtr.Zero); }
    public static void Click(int x, int y) {
        SetCursorPos(x, y); System.Threading.Thread.Sleep(100);
        mouse_event(2, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(60);
        mouse_event(4, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(250);
    }
}
'@
[void][PdcShot]::SetProcessDpiAwarenessContext([IntPtr](-4))

$script:proc = $null
$script:hwnd = [IntPtr]::Zero

function Start-Pdc([switch]$Sidebar) {
    $psi = [Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $EditorExe
    $psi.WorkingDirectory = $repo
    $psi.UseShellExecute = $false
    $psi.Environment['LOCALAPPDATA'] = $profile
    $psi.Environment['APPDATA'] = Join-Path $profile 'Roaming'
    $psi.Environment['PDC_THEME'] = 'dark'
    $psi.Environment['PDC_IME_LOG'] = 'off'
    $psi.ArgumentList.Add('--quit-without-save')
    if ($Sidebar) { $psi.ArgumentList.Add('--open-sidebar') }
    $psi.ArgumentList.Add((Join-Path $repo 'sample\hello.md'))
    $script:proc = [Diagnostics.Process]::Start($psi)
    $script:hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 100 -and $script:hwnd -eq [IntPtr]::Zero; $i++) {
        Start-Sleep -Milliseconds 100
        $script:hwnd = [PdcShot]::Find([uint32]$script:proc.Id)
    }
    if ($script:hwnd -eq [IntPtr]::Zero) { throw '编辑器窗口未出现' }
    [PdcShot]::Nudge()
    [void][PdcShot]::SetForegroundWindow($script:hwnd)
    [PdcShot]::SwitchToThisWindow($script:hwnd, $true)
    [void][PdcShot]::ShowWindow($script:hwnd, 9)
    [void][PdcShot]::SetWindowPos($script:hwnd, [IntPtr](-1), 40, 40, 1600, 1000, 0x0014)
    Start-Sleep -Milliseconds 1000
    for ($i = 0; $i -lt 20 -and [PdcShot]::GetForegroundWindow() -ne $script:hwnd; $i++) {
        [PdcShot]::Nudge()
        [void][PdcShot]::SetForegroundWindow($script:hwnd)
        [PdcShot]::SwitchToThisWindow($script:hwnd, $true)
        Start-Sleep -Milliseconds 100
    }
    if ([PdcShot]::GetForegroundWindow() -ne $script:hwnd) { throw '编辑器未获得前台焦点，停止发送按键' }
}

function Stop-Pdc {
    if ($null -eq $script:proc) { return }
    Write-Output "清理截图进程：$($script:proc.Id)"
    if (-not $script:proc.HasExited) {
        & taskkill.exe /PID $script:proc.Id /T /F | Out-Null
        [void]$script:proc.WaitForExit(3000)
    }
    $script:proc.Dispose()
    $script:proc = $null
    $script:hwnd = [IntPtr]::Zero
}

function Capture([string]$Name) {
    [PdcShot]::Nudge()
    [void][PdcShot]::SetWindowPos($script:hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0013)
    [void][PdcShot]::SetForegroundWindow($script:hwnd)
    [PdcShot]::SwitchToThisWindow($script:hwnd, $true)
    Start-Sleep -Milliseconds 600
    if ([PdcShot]::GetForegroundWindow() -ne $script:hwnd) { throw "截图前 ProjectDocs 失去焦点：$Name" }
    $title = [Text.StringBuilder]::new(512)
    [void][PdcShot]::GetWindowTextW($script:hwnd, $title, 512)
    Write-Output "截图窗口：$title"
    $r = [PdcShot+RECT]::new()
    if (-not [PdcShot]::GetWindowRect($script:hwnd, [ref]$r)) { throw 'GetWindowRect 失败' }
    $w = $r.Right - $r.Left; $h = $r.Bottom - $r.Top
    $bmp = [Drawing.Bitmap]::new($w, $h)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.Left, $r.Top, 0, 0, [Drawing.Size]::new($w, $h))
    $g.Dispose()
    $path = Join-Path $outDir $Name
    $bmp.Save($path, [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Output "已截取 $Name（${w}x${h}）"
}

$ctrlShiftAlt = [ushort[]]@(0x11, 0x10, 0x12)
$alt = [ushort[]]@(0x12)

try {
    Start-Pdc
    Capture 'fig-02-overview.png'
    [PdcShot]::Chord($script:hwnd, $alt, 0x46)
    Capture 'fig-04-menu-file.png'
    Stop-Pdc

    Start-Pdc
    [PdcShot]::Chord($script:hwnd, $alt, 0x54)
    Capture 'fig-26-tools-menu.png'
    Stop-Pdc

    Start-Pdc
    [PdcShot]::Chord($script:hwnd, $alt, 0x54)
    [PdcShot]::Click(850, 175)
    Start-Sleep -Milliseconds 800
    Capture 'fig-21-settings.png'
    Stop-Pdc

    Start-Pdc
    [PdcShot]::Chord($script:hwnd, $ctrlShiftAlt, 0x56)
    Start-Sleep -Milliseconds 1500
    Capture 'fig-27-pure-preview.png'
    Stop-Pdc

    Start-Pdc -Sidebar
    [PdcShot]::Click(740, 175)
    Start-Sleep -Milliseconds 1500
    Capture 'fig-25-workspace-preview.png'
    Stop-Pdc
} finally {
    Stop-Pdc
}
