# 对照实验：在**普通 WinForms 文本框**里试当前输入法能不能打出字。
#
# 为什么要这个脚本
# ----------------
# 「豆包在本编辑器里打不进字」有两种可能：
#   a) 本编辑器缺东西（我们该修）；
#   b) 豆包在这台机器的**任何**程序里都不灵（与本编辑器无关）。
# 判别方法：拿一个**与本编辑器毫无关系的普通 Win32 编辑框**（WinForms `TextBox`
# 就是 Win32 `EDIT` 的托管包装）当对照，用同样的真按键（`SendInput`）敲 `nihao`+空格。
#
# 为什么必须是**真**消息循环
#   `Application::DoEvents()` 那种空转不足以让输入法完成合成（第一版就是这么写的，
#   结果连普通 ASCII 都收不到，实验无效）。这里用 `Application::Run` + 定时器：
#   窗口显示 → 等 900 ms → 发键 → 等 1300 ms → 读文本 → 关窗。
param(
    [string]$Out = '',
    [int]$WaitMs = 900,
    [string]$Keys = 'nihao '
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class KB {
    [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] public struct IN { public uint type; public KI ki; public uint p0, p1; }
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, IN[] i, int s);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, IntPtr e);
    [DllImport("user32.dll")] public static extern ushort VkKeyScan(char c);
    public static void Nudge() { mouse_event(0x0001, 0, 0, 0, IntPtr.Zero); }
    public static void Down(ushort vk) { IN i = new IN(); i.type=1; i.ki.wVk=vk; SendInput(1, new IN[]{i}, Marshal.SizeOf(typeof(IN))); }
    public static void Up(ushort vk) { IN i = new IN(); i.type=1; i.ki.wVk=vk; i.ki.dwFlags=2; SendInput(1, new IN[]{i}, Marshal.SizeOf(typeof(IN))); }
    public static void Tap(ushort vk) { Down(vk); Up(vk); }
}
'@

if (-not $Out) { $Out = Join-Path (Get-Location) '.pdc-tmp\ime\control-result.txt' }

$form = New-Object System.Windows.Forms.Form
$form.Text = 'ProjectDocs IME 对照实验（普通 WinForms 编辑框）'
$form.Width = 820
$form.Height = 260
$form.TopMost = $true
$form.StartPosition = 'CenterScreen'
$box = New-Object System.Windows.Forms.TextBox
$box.Multiline = $true
$box.Dock = 'Fill'
$box.Font = New-Object System.Drawing.Font 'Microsoft YaHei UI', 18
$form.Controls.Add($box)
$form.Add_Shown({
    $box.Focus()
    $form.Activate()
})

$script:result = 'not-started'
$stage = 0
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 100
$timer.Add_Tick({
    $script:stage++
    $ms = $script:stage * 100
    if ($ms -eq 400) {
        # 抢前台（三道门，与 drive-keys.ps1 同一个手法）
        [KB]::Nudge()
        [KB]::SetForegroundWindow($form.Handle) | Out-Null
        [KB]::SwitchToThisWindow($form.Handle, $true)
        $fg = [KB]::GetForegroundWindow()
        if ($fg -ne $form.Handle) { $script:result = "ABORT: 拿不到前台（fg=$fg）" }
        else { $script:result = 'foreground-ok' }
    }
    elseif ($ms -eq $WaitMs) {
        if ($script:result -eq 'foreground-ok') {
            foreach ($ch in $Keys.ToCharArray()) {
                $vk = [KB]::VkKeyScan($ch)
                [KB]::Tap([uint16]($vk -band 0xFF))
                Start-Sleep -Milliseconds 90
            }
            $script:result = 'keys-sent'
        }
    }
    elseif ($ms -eq ($WaitMs + 1400)) {
        $script:result = "text=[$($box.Text)]"
        $timer.Stop()
        $form.Close()
    }
})

$form.Add_FormClosed({ })
[System.Windows.Forms.Application]::Run($form)
[System.IO.File]::WriteAllText($Out, $script:result, (New-Object System.Text.UTF8Encoding $false))
Write-Output $script:result
