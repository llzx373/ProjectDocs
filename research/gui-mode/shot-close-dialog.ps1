# 截取「关闭时弹出的保存对话框」（`docs/images/fig-23-close-prompt.png` 的生成器）。
#
# 为什么需要脚本，而不是手动截一张图
# ----------------------------------
# 这张图是用户手册里的**验收证据**：它必须证明「按窗口关闭按钮 → 屏幕上出现的
# 是一个三按钮对话框（保存 / 放弃修改 / 取消）」。手动截图没法在评审时复现，
# 也没法在对话框改版后重新生成 —— 所以把「弄脏文档 → 触发关闭 → 截图」写成脚本。
#
# 为什么不用 `MessageBoxW`/TaskDialog 让脚本更容易截
#   那两种做法被 `crate::close` 的模块文档明确排除（本项目禁止嵌套消息循环）。
#   自绘对话框是子窗口里的**普通绘制**，所以这里的截屏就是最终效果。
#
# 步骤
#   ① 用 `PostMessage(WM_CHAR)` 打几个字（不走输入法，因此与当前输入法状态无关）；
#   ② 起编辑器（**不带** `--quit-without-save`，否则关闭时不会问）；
#   ③ 抢前台 → 打几个字（文档变脏）→ 投 `WM_CLOSE`（等于点 `×` / Alt+F4）；
#   ④ 等一帧，截窗口矩形（含非客户区）→ PNG；
#   ⑤ 收窗口（`Esc` 取消对话框，再直接 Kill，避免留下未保存的现场）。
param(
    [string]$File = '',
    [string]$Out = '',
    [string]$EditorExe = '',
    [int]$WaitMs = 1500,
    [string]$DirtyText = "unsaved edit"
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $EditorExe) { $EditorExe = Join-Path $repoRoot 'target\release\editor.exe' }
if (-not $Out) { $Out = Join-Path $repoRoot 'docs\images\fig-23-close-prompt.png' }
if (-not $File) {
    $File = Join-Path $repoRoot '.pdc-tmp\shot\close-dialog.txt'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $File) | Out-Null
    # LF 写盘（仓库的 `.gitattributes` 要求文本统一 LF）。
    [System.IO.File]::WriteAllText($File, "示例文档`n第二行文字`n")
}

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Shot {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool altTab);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, IntPtr e);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    // **本脚本必须自己声明 DPI 感知**：否则 `GetWindowRect` 返回的是「逻辑像素」，
    // 而窗口是 per-monitor-v2（实测 200% 缩放下真实客户区 2200×1400、脚本只看到
    // 1100×700），于是截出来的图只有左上四分之一，看着像「对话框跑到右下角」。
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
    public static void BeDpiAware() { SetProcessDpiAwarenessContext(new IntPtr(-4)); }  // PER_MONITOR_AWARE_V2

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT { public uint type; public KEYBDINPUT ki; public uint pad0, pad1; }
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    public const uint WM_CHAR = 0x0102;
    public const uint WM_CLOSE = 0x0010;

    public static void Key(ushort vk, bool down) {
        INPUT i = new INPUT();
        i.type = 1;
        i.ki.wVk = vk;
        i.ki.dwFlags = down ? 0u : 2u;
        SendInput(1, new INPUT[] { i }, Marshal.SizeOf(typeof(INPUT)));
    }
    public static void Chord(ushort mod, ushort key) {
        Key(mod, true);
        Key(key, true);
        System.Threading.Thread.Sleep(40);
        Key(key, false);
        Key(mod, false);
    }
    // 零位移的鼠标事件：让本进程成为「最后一个输入事件的来源」，这样
    // `SetForegroundWindow` 才不会被前台锁拒绝（与 `drive-keys.ps1` 同一个手法）。
    public static void Nudge() {
        mouse_event(0x0001, 0, 0, 0, IntPtr.Zero);
    }
}
'@

$full = (Resolve-Path -LiteralPath $File).Path
$log = Join-Path (Split-Path -Parent $Out) 'shot-close-dialog.log'
$stdout = [System.IO.Path]::ChangeExtension($log, '.stdout.txt')
$stderr = [System.IO.Path]::ChangeExtension($log, '.stderr.txt')

# `Ctrl+V` 的内容来自剪贴板 —— 不经过输入法，所以与 Win+Space 切到哪种输入法无关。
Set-Clipboard -Value $Text

# **必须重定向**：否则 GUI 子进程继承本 shell 的 stdout 管道，调用方会一直
# 等到它退出（见 `drive-keys.ps1` 里同一段注释）。
$env:PDC_DEBUG_DIALOG = "1"
$proc = Start-Process -FilePath $EditorExe -ArgumentList @($full) `
    -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
Start-Sleep -Milliseconds $WaitMs
$proc.Refresh()
$hwnd = $proc.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) {
    Start-Sleep -Milliseconds 900
    $proc.Refresh()
    $hwnd = $proc.MainWindowHandle
}
if ($hwnd -eq [IntPtr]::Zero) { throw "拿不到主窗口句柄（pid=$($proc.Id)）" }

# 抢前台（三道门，见 drive-keys.ps1）。
[Shot]::Nudge()
$null = [Shot]::ShowWindow($hwnd, 6)
Start-Sleep -Milliseconds 120
$null = [Shot]::ShowWindow($hwnd, 9)
$null = [Shot]::SetForegroundWindow($hwnd)
[Shot]::SwitchToThisWindow($hwnd, $true)
for ($n = 0; $n -lt 20; $n++) {
    if ([Shot]::GetForegroundWindow() -eq $hwnd) { break }
    Start-Sleep -Milliseconds 100
    $null = [Shot]::SetForegroundWindow($hwnd)
    [Shot]::SwitchToThisWindow($hwnd, $true)
}
if ([Shot]::GetForegroundWindow() -ne $hwnd) {
    $proc.Kill()
    throw "窗口没能拿到前台焦点 —— 为保证不把按键敲进别的程序，本次不发送按键"
}
Start-Sleep -Milliseconds 250
# 把窗口调成手册里常见的一屏大小（默认几何可能很小，图上就看不出对话框的比例）。
# 定尺寸（逻辑像素）：一张图里既看得清正文，卡片也不至于小到看不出按钮。
$null = [Shot]::ShowWindow($hwnd, 9)   # SW_RESTORE
Start-Sleep -Milliseconds 200
$null = [Shot]::SetWindowPos($hwnd, [IntPtr]::Zero, 120, 60, 1560, 940, 0x0004)  # SWP_NOZORDER
Start-Sleep -Milliseconds 600

# ② 弄脏文档 → ① 触发关闭（`WM_CLOSE` 被接管 → 对话框）
#
# 用 `PostMessage(WM_CHAR)` 直接投字符，**不走输入法也不依赖前台焦点**：
# 截图脚本不该被「当前是哪一种输入法」影响（实测 `Ctrl+V` 会被豆包吃掉 ——
# 它把 `Ctrl+V` 当成自己合成串里的粘贴）。`WM_CHAR` 是窗口过程的既有入口，
# 与用户逐字打字走的是同一条路径（`char_route` → `EditKey::TypeChar`）。
foreach ($ch in $DirtyText.ToCharArray()) {
    $null = [Shot]::PostMessage($hwnd, [Shot]::WM_CHAR, [IntPtr][int][char]$ch, [IntPtr]1)
}
Start-Sleep -Milliseconds 700
Write-Output ("title-after-typing=" + (Get-Process -Id $proc.Id).MainWindowTitle)
# `WM_CLOSE` = 用户点标题栏那个 `×`（Alt+F4 也是它）。
$null = [Shot]::PostMessage($hwnd, [Shot]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
Start-Sleep -Milliseconds 900
Write-Output ("title-after-close=" + (Get-Process -Id $proc.Id).MainWindowTitle)

# 截图：**截整屏再裁窗口**（与 `shot.ps1` 同一条路）。
#
# 为什么不用 `PrintWindow` / 不按物理像素算尺寸：本脚本是 DPI **不感知**的进程，
# 而编辑器是 per-monitor-v2（本机 200%）。于是 `GetWindowRect` 给的是**逻辑**像素、
# `PrintWindow` 画进逻辑尺寸的位图里就是「左上四分之一」—— 第一版图就是这么变成
# 「对话框跑到右下角」的（其实是窗口整个比脚本以为的大一倍）。整屏截 + 同一个
# 坐标系下裁，两边天然一致；顺带把窗口最大化，裁出来的就是一张完整的桌面照。
$rect = New-Object Shot+RECT
if (-not [Shot]::GetWindowRect($hwnd, [ref]$rect)) { throw "GetWindowRect 失败" }
# **两套坐标的换算**：`GetWindowRect` 给的是**逻辑**像素（.NET 从非 DPI 感知的
# 程序集里拿到的就是这套），而 `CopyFromScreen` 抓的是**物理**像素（本机 200%，
# 差一倍）。第一版没做这一步，截出来的就是「左上四分之一」—— 图上看着像对话框
# 跑到了右下角，其实窗口比脚本以为的大一倍。缩放比直接问窗口自己。
$scale = [Shot]::GetDpiForWindow($hwnd) / 96.0
if ($scale -le 0) { $scale = 1.0 }
$px = [int]($rect.Left * $scale)
$py = [int]($rect.Top * $scale)
$w = [int](($rect.Right - $rect.Left) * $scale)
$h = [int](($rect.Bottom - $rect.Top) * $scale)
$bmp = New-Object System.Drawing.Bitmap $w, $h
$gfx = [System.Drawing.Graphics]::FromImage($bmp)
$gfx.CopyFromScreen($px, $py, 0, 0, (New-Object System.Drawing.Size $w, $h))
$gfx.Dispose()
# 统一到手册其它图的宽度（1600 px）。
if ($bmp.Width -ne 1600) {
    $scaled = New-Object System.Drawing.Bitmap 1600, ([int](1600.0 * $bmp.Height / $bmp.Width))
    $gg = [System.Drawing.Graphics]::FromImage($scaled)
    $gg.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $gg.DrawImage($bmp, 0, 0, $scaled.Width, $scaled.Height)
    $gg.Dispose()
    $bmp.Dispose()
    $bmp = $scaled
}
$w = $bmp.Width
$h = $bmp.Height
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Out) | Out-Null
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()

# ③ 收拾现场：`Esc` 取消对话框，再 Kill（不留未保存的现场）。
[Shot]::Key(0x1B, $true); [Shot]::Key(0x1B, $false)
Start-Sleep -Milliseconds 150
if (-not $proc.HasExited) { $proc.Kill() }

$info = Get-Item $Out
Write-Output ("saved={0} bytes={1} window={2}x{3} pid={4}" -f $info.FullName, $info.Length, $w, $h, $proc.Id)
