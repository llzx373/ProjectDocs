# 把一串**按键**送进 ProjectDocs 窗口，然后关掉它（输入法诊断用）。
#
# # 两种投递方式（`-Mode`），它们回答的是**不同**的问题
#
# | 模式 | 做法 | 它回答什么 |
# |---|---|---|
# | `post` | `PostMessage(WM_KEYDOWN/WM_KEYUP)` 直接投给那个窗口 | 「输入法会不会处理**这个线程消息队列里**的按键」。不需要前台焦点，因此脚本可以无人值守地跑 |
# | `input` | `SendInput` 走真实输入队列 | 「用户真的敲键盘时会发生什么」。**必须**先把窗口弄到前台，否则键会落进前台那个别的窗口里 |
#
# 两种都值得跑：`post` 便宜且安全（不会把字敲进别的程序），`input` 才是用户视角。
#
# # 为什么要按键而不是直接 `PostMessage(WM_CHAR)`
#
# `WM_CHAR` 是输入法**之后**的产物。直接塞它等于跳过整条输入法处理链
# （`WM_KEYDOWN` → IME → 合成 → 上屏），于是无论输入法坏没坏，测出来都"正常"。
#
# # 输入法的日志
#
# 由被驱动进程的 `PDC_IME_LOG` 环境变量决定（见 `crates/shell/src/ime.rs`）；
# 本脚本只负责把它回显出来。
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$File,
    # 要敲的字：字母 / 数字 / 逗号 / 句点 / 空格；特殊键写成 `<space>` `<enter>` `<esc>`
    # `<backspace>` `<tab>` `<win-space>`（Win+Space 切换输入法，只在 `input` 模式有效）。
    [string]$Text = 'nihao<space>',
    [string]$Log = '',
    [ValidateSet('post', 'input')][string]$Mode = 'post',
    [int]$WaitMs = 2000,
    [int]$KeyGapMs = 60,
    [int]$SettleMs = 800,
    # 额外等多久再关窗（想手动在窗口里操作时用）。
    [int]$HoldMs = 0,
    [switch]$KeepOpen
)

$ErrorActionPreference = 'Stop'

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Win {
    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT {
        public ushort wVk; public ushort wScan; public uint dwFlags; public uint time;
        public IntPtr dwExtraInfo;
    }
    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT {
        public uint type; public KEYBDINPUT ki; public uint pad0; public uint pad1;
    }
    [DllImport("user32.dll", SetLastError = true)]
    public static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")]
    public static extern uint MapVirtualKey(uint code, uint mapType);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, IntPtr pid);
    [DllImport("kernel32.dll")]
    public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")]
    public static extern bool AttachThreadInput(uint attach, uint attachTo, bool fAttach);
    [DllImport("user32.dll")]
    public static extern void SwitchToThisWindow(IntPtr hWnd, bool altTab);

    /// 注入一个**零位移**的鼠标移动：不改变任何窗口，但让本进程成为
    /// 「最后一个输入事件的来源」—— 前台切换的门槛之一。
    public static void Nudge() {
        var input = new INPUT { type = 0 };
        input.ki.wVk = 0;
        input.ki.dwFlags = 0x0001u; // MOUSEEVENTF_MOVE
        input.ki.time = 0;
        SendInput(1, new[] { input }, Marshal.SizeOf(typeof(INPUT)));
    }

    public static bool Key(ushort vk, bool down) {
        var input = new INPUT { type = 1 };
        input.ki.wVk = vk;
        input.ki.dwFlags = down ? 0u : 2u; // KEYEVENTF_KEYUP
        return SendInput(1, new[] { input }, Marshal.SizeOf(typeof(INPUT))) == 1;
    }
    public static bool Post(IntPtr hwnd, ushort vk, bool down) {
        uint scan = MapVirtualKey(vk, 0);
        long lparam = 1 | ((long)scan << 16);
        if (!down) { lparam |= 0xC0000000L; }
        uint msg = down ? 0x0100u : 0x0101u; // WM_KEYDOWN / WM_KEYUP
        return PostMessage(hwnd, msg, (IntPtr)vk, (IntPtr)lparam);
    }
    public static bool Chord(ushort modifier, ushort vk) {
        Key(modifier, true); System.Threading.Thread.Sleep(30);
        bool ok = Key(vk, true); System.Threading.Thread.Sleep(30);
        Key(vk, false); System.Threading.Thread.Sleep(30); Key(modifier, false);
        return ok;
    }
}
'@

$special = @{
    '<space>'     = 0x20
    '<enter>'     = 0x0D
    '<esc>'       = 0x1B
    '<backspace>' = 0x08
    '<tab>'       = 0x09
}

# ── 启动 ──────────────────────────────────────────────────────────────────
$full = (Resolve-Path -LiteralPath $File).Path
if (-not $Log) { $Log = [System.IO.Path]::ChangeExtension($full, '.imelog') }
$logDir = Split-Path -Parent $Log
if ($logDir) { $null = New-Item -ItemType Directory -Force $logDir }
$stdout = [System.IO.Path]::ChangeExtension($Log, '.stdout.txt')
$stderr = [System.IO.Path]::ChangeExtension($Log, '.stderr.txt')
$env:PDC_IME_LOG = $Log
Remove-Item -LiteralPath $Log -ErrorAction SilentlyContinue

# **必须重定向**：GUI 程序若继承了本 shell 的 stdout 管道，调用方（DSH / CI）
# 会一直等到它退出才拿到 EOF —— 那样「起一个窗口、敲几个键、关掉」就变成一个
# 永远不返回的命令（实测卡了 5 分钟）。
$proc = Start-Process -FilePath $Exe -ArgumentList @($full, '--quit-without-save') `
    -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
Start-Sleep -Milliseconds $WaitMs
$proc.Refresh()
$hwnd = $proc.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) {
    Start-Sleep -Milliseconds 800
    $proc.Refresh()
    $hwnd = $proc.MainWindowHandle
}
if ($hwnd -eq [IntPtr]::Zero) { throw "拿不到主窗口句柄（pid=$($proc.Id)）" }

# ── `input` 模式：先把窗口弄到前台，并且**验证**它真的成了前台 ─────────────
if ($Mode -eq 'input') {
    # 前台切换的三道门（Windows 只允许「前台进程」或「刚收到过输入」的进程抢前台）：
    # ① 先注入一个**零位移的鼠标事件** —— 它不改变任何窗口的内容，但让本进程成为
    #    「最后一个输入事件的来源」，于是 `SetForegroundWindow` 不再被拒绝；
    # ② 最小化再还原（任务栏点击的等价物，系统会把它带到前台）；
    # ③ `SwitchToThisWindow`（Alt+Tab 的底层）。
    [Win]::Nudge()
    $null = [Win]::ShowWindow($hwnd, 6)   # SW_MINIMIZE
    Start-Sleep -Milliseconds 120
    $null = [Win]::ShowWindow($hwnd, 9)   # SW_RESTORE
    $null = [Win]::SetForegroundWindow($hwnd)
    [Win]::SwitchToThisWindow($hwnd, $true)
    for ($n = 0; $n -lt 20; $n++) {
        if ([Win]::GetForegroundWindow() -eq $hwnd) { break }
        Start-Sleep -Milliseconds 100
        $null = [Win]::SetForegroundWindow($hwnd)
        [Win]::SwitchToThisWindow($hwnd, $true)
    }
    if ([Win]::GetForegroundWindow() -ne $hwnd) {
        $proc.Kill()
        throw "窗口没能拿到前台焦点（前台仍是 $([Win]::GetForegroundWindow())）—— 为保证不把字敲进别的程序，本次不发送按键"
    }
    Start-Sleep -Milliseconds 200
}

# ── 逐键发送 ──────────────────────────────────────────────────────────────
function Send-One([ushort]$vk) {
    if ($Mode -eq 'post') {
        $null = [Win]::Post($hwnd, $vk, $true)
        Start-Sleep -Milliseconds 15
        $null = [Win]::Post($hwnd, $vk, $false)
    } else {
        $null = [Win]::Key($vk, $true)
        Start-Sleep -Milliseconds 20
        $null = [Win]::Key($vk, $false)
    }
    Start-Sleep -Milliseconds $KeyGapMs
}

$i = 0
while ($i -lt $Text.Length) {
    if ($Text[$i] -eq '<') {
        $end = $Text.IndexOf('>', $i)
        if ($end -lt 0) { break }
        $name = $Text.Substring($i, $end - $i + 1).ToLowerInvariant()
        if ($name -eq '<win-space>') {
            if ($Mode -eq 'input') { $null = [Win]::Chord(0x5B, 0x20); Start-Sleep -Milliseconds 400 }
        } elseif ($name -eq '<ctrl-s>') {
            # Ctrl+S 保存（TSF 上屏之后的文字要落盘才能被脚本看到）。
            if ($Mode -eq 'input') { $null = [Win]::Chord(0x11, 0x53); Start-Sleep -Milliseconds 500 }
        } elseif ($special.ContainsKey($name)) {
            Send-One ([ushort]$special[$name])
        } else {
            Write-Warning "未知特殊键 $name"
        }
        $i = $end + 1
        continue
    }
    $ch = $Text[$i]
    $vk = $null
    if ($ch -ge 'a' -and $ch -le 'z') { $vk = [ushort](0x41 + ([int][char]$ch - [int][char]'a')) }
    elseif ($ch -ge 'A' -and $ch -le 'Z') { $vk = [ushort](0x41 + ([int][char]$ch - [int][char]'A')) }
    elseif ($ch -ge '0' -and $ch -le '9') { $vk = [ushort](0x30 + ([int][char]$ch - [int][char]'0')) }
    elseif ($ch -eq ' ') { $vk = [ushort]0x20 }
    elseif ($ch -eq ',') { $vk = [ushort]0xBC }
    elseif ($ch -eq '.') { $vk = [ushort]0xBE }
    if ($null -ne $vk) { Send-One $vk }
    $i++
}

Start-Sleep -Milliseconds ($SettleMs + $HoldMs)

if (-not $KeepOpen) {
    if (-not $proc.HasExited) { $null = $proc.CloseMainWindow() }
    for ($n = 0; $n -lt 50 -and -not $proc.HasExited; $n++) { Start-Sleep -Milliseconds 100 }
    if (-not $proc.HasExited) { $proc.Kill() }
}

if (Test-Path -LiteralPath $Log) {
    Write-Output "--- PDC_IME_LOG ($Mode) ---"
    Get-Content -LiteralPath $Log
} else {
    Write-Output "日志不存在：$Log"
}
