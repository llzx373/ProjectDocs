# 光标语义的真实窗口验收：`PDC_DEBUG_CURSOR=1` 让应用自己报出每条 WM_SETCURSOR 的
# 三个判据（菜单层 / 分隔条 / I-beam），脚本按**手写的期望值**逐点断言。
#
# # 为什么用应用自己的判据，而不是 `GetCursorInfo`
#
# 同一个系统光标在不同 DPI 上下文下是不同的句柄与位图（实测见过 0x10003 / 0x10005 /
# 0x10019 三种句柄、64x64 与 90x90 两种尺寸），按句柄比会假红；而「这个点上该不该是
# 文字光标」正是判据本身要说的事。
#
# # 为什么面板用**鼠标点菜单**打开，而不是组合键
#
# 本机是远程桌面，`keybd_event` 注入的 Ctrl/Shift 组合键会被前台/焦点状态吃掉
# （实测 F6 / Ctrl+F / Ctrl+P 全部没反应，而鼠标点击与 `Alt+F` 正常）。脚本因此只用
# **鼠标**驱动：菜单栏项 → 弹出层行，坐标由 `chrome.rs` / `menu.rs` 的常量算出来。
#
# 用法（在仓库根）：
#   pwsh -NoProfile -File docs\verify-cursors.ps1 -OnRequest
#   pwsh -NoProfile -File docs\verify-cursors.ps1 -OnRequest -Shots .\.pdc-tmp\shots
#
# 退出码：0 = 全部符合期望；1 = 有不符合的项（逐条打印实际值）。
#
# # 这是**按需**脚本，不进任何日常验证流程
#
# 它会抢前台、把真实鼠标挪到指定坐标并点击客户区 —— 在用户正用着这台机器时跑，
# 就是「抢鼠标 + 抢窗口」。所以它**缺省什么都不做**（打印一句怎么跑就退出 0），
# 只有显式加 `-OnRequest` 才真的开始检查。
#
# 什么时候该跑它：**用户报告光标 / 命中相关的现象时**，或者改动了
# `app::cursor_is_ibeam` / `overlay_hides_text` / 面板几何这批判据之后。
# 排查其他问题（文件树、搜索、保存、性能）时**不要**跑 —— 那些有 `cargo test`
# 与 `.pdc-tmp` 里的无窗口探针。
[CmdletBinding()]
param(
    [switch]$OnRequest,
    [string]$Exe = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\editor.exe'),
    [string]$Shots = ''
)

if (-not $OnRequest) {
    Write-Output 'docs\verify-cursors.ps1 是按需脚本：它会抢前台并移动真实鼠标，不跟随日常验证运行。'
    Write-Output '只在用户报告光标 / 命中问题（或改动了命中判据）时跑：'
    Write-Output '  pwsh -NoProfile -File docs\verify-cursors.ps1 -OnRequest'
    exit 0
}

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$workspace = Join-Path $repo 'sample'
if (-not (Test-Path $Exe)) { throw "找不到 $Exe（先 cargo build --release）" }
if (-not (Test-Path (Join-Path $workspace 'hello.md'))) { throw '找不到 sample\hello.md' }

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class UiCursor {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, p) => {
            uint id; GetWindowThreadProcessId(h, out id);
            if (id != pid || !IsWindowVisible(h)) return true;
            var cls = new StringBuilder(128); GetClassNameW(h, cls, 128);
            if (cls.ToString() != "ProjectDocsMainWindow") return true;
            RECT r; GetWindowRect(h, out r);
            if (r.Right - r.Left > 600 && r.Bottom - r.Top > 400) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static void Nudge() { mouse_event(1, 0, 0, 0, IntPtr.Zero); }
    // 先挪开 2 px 再回到目标点：保证系统真的发一条 WM_MOUSEMOVE → WM_SETCURSOR。
    public static void Park(int x, int y) {
        SetCursorPos(x - 2, y - 2); System.Threading.Thread.Sleep(70);
        SetCursorPos(x, y); System.Threading.Thread.Sleep(180);
    }
    public static void Click(int x, int y) {
        SetCursorPos(x, y); System.Threading.Thread.Sleep(120);
        mouse_event(2, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(80);
        mouse_event(4, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(320);
    }
    public static void PostEsc(IntPtr hwnd) {
        PostMessageW(hwnd, 0x0100, (IntPtr)0x1B, (IntPtr)0x00010001);
        System.Threading.Thread.Sleep(180);
    }
    public static void Alt(byte vk) {
        keybd_event(0x12, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(60);
        keybd_event(vk, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(60);
        keybd_event(vk, 0, 2, IntPtr.Zero); System.Threading.Thread.Sleep(60);
        keybd_event(0x12, 0, 2, IntPtr.Zero); System.Threading.Thread.Sleep(260);
    }
}
'@

[void][UiCursor]::SetProcessDpiAwarenessContext([IntPtr](-4))

# ── 与 `chrome.rs` / `menu.rs` 对齐的常量（96 DPI 逻辑像素）─────────────────
$TITLE_H = 30; $MENU_H = 24; $TOOLBAR_H = 30
$BAR_ITEM_W = 60; $POPUP_ROW_H = 24; $POPUP_SEP_H = 7
$MENU_FILE = 0; $MENU_VIEW = 4; $MENU_GOTO = 5; $MENU_TOOLS = 6

# 临时 profile：`preview.engine=native` 让预览面板由**本应用**绘制（WebView2 是子窗口，
# 光标消息根本到不了主窗口，那条断言就只能 SKIP）；`preview.width=240` 保证 600 逻辑宽
# 的窗口里正文还留得下（`preview::MIN_BODY_WIDTH` = 280）。
$profileDir = Join-Path ([IO.Path]::GetTempPath()) ("pdc-cursor-profile-{0}" -f [guid]::NewGuid().ToString('N'))
$settingsDir = Join-Path $profileDir 'ProjectDocs'
New-Item -ItemType Directory -Force -Path $settingsDir | Out-Null
[IO.File]::WriteAllText(
    (Join-Path $settingsDir 'settings.txt'),
    "version=1`npreview.engine=native`npreview.width=240`nrestore_session=false`nwindow.remember_geometry=false`n",
    [Text.UTF8Encoding]::new($false))
$log = Join-Path ([IO.Path]::GetTempPath()) ("pdc-cursor-{0}.log" -f [guid]::NewGuid().ToString('N'))
$psi = [Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $Exe
$psi.WorkingDirectory = $repo
$psi.UseShellExecute = $false
$psi.RedirectStandardError = $true
$psi.Environment['PDC_DEBUG_CURSOR'] = '1'
$psi.Environment['PDC_IME_LOG'] = 'off'
$psi.Environment['LOCALAPPDATA'] = $profileDir
$psi.Environment['APPDATA'] = (Join-Path $profileDir 'Roaming')
$psi.ArgumentList.Add('--quit-without-save')
$psi.ArgumentList.Add('--open-sidebar')
$psi.ArgumentList.Add($workspace)
$psi.ArgumentList.Add((Join-Path $workspace 'hello.md'))
$proc = [Diagnostics.Process]::Start($psi)
$null = Register-ObjectEvent -InputObject $proc -EventName ErrorDataReceived -Action {
    if ($EventArgs.Data) { Add-Content -LiteralPath $Event.MessageData -Value $EventArgs.Data }
} -MessageData $log
$proc.BeginErrorReadLine()

$script:failures = New-Object System.Collections.Generic.List[string]
$script:skips = New-Object System.Collections.Generic.List[string]
$script:checks = 0
$script:hwnd = [IntPtr]::Zero
$script:scale = 1.0
$script:shotDir = $Shots

function Shot([string]$name) {
    if (-not $script:shotDir) { return }
    $r = New-Object UiCursor+RECT
    [void][UiCursor]::GetWindowRect($script:hwnd, [ref]$r)
    $w = $r.Right - $r.Left
    $h = $r.Bottom - $r.Top
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.Left, $r.Top, 0, 0, (New-Object System.Drawing.Size $w, $h))
    $g.Dispose()
    $bmp.Save((Join-Path $script:shotDir ("cursor-" + $name + ".png")), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

function To-Screen([double]$lx, [double]$ly) {
    $p = New-Object UiCursor+POINT
    $p.X = [int]($lx * $script:scale)
    $p.Y = [int]($ly * $script:scale)
    [void][UiCursor]::ClientToScreen($script:hwnd, [ref]$p)
    return $p
}

function Park-Scale([double]$lx, [double]$ly) {
    $p = To-Screen $lx $ly
    [UiCursor]::Park($p.X, $p.Y)
}

function Click-Scale([double]$lx, [double]$ly) {
    $p = To-Screen $lx $ly
    [UiCursor]::Click($p.X, $p.Y)
}

# 抢回前台。
#
# `SetForegroundWindow` 在「用户正在操作别的窗口」时会被系统拒绝（而且我们没法问用户
# 要不要让渡前台）。退路是**点一下自己**：点击是用户级输入，系统允许它激活窗口。
# 所以顺序是「先礼（SetForegroundWindow / SwitchToThisWindow）→ 后兵（点客户区）」。
function Ensure-Focus {
    for ($i = 0; $i -lt 20; $i++) {
        if ([UiCursor]::GetForegroundWindow() -eq $script:hwnd) { return }
        [UiCursor]::Nudge()
        [void][UiCursor]::SetForegroundWindow($script:hwnd)
        [UiCursor]::SwitchToThisWindow($script:hwnd, $true)
        Start-Sleep -Milliseconds 100
    }
    # 还没拿到：点一下正文（正文中间，不碰任何按钮 / 输入条）。
    $p = To-Screen 300 300
    [UiCursor]::Click($p.X, $p.Y)
    for ($i = 0; $i -lt 20; $i++) {
        if ([UiCursor]::GetForegroundWindow() -eq $script:hwnd) { return }
        Start-Sleep -Milliseconds 100
    }
}

function Close-Overlays {
    for ($i = 0; $i -lt 3; $i++) { [UiCursor]::PostEsc($script:hwnd) }
    Start-Sleep -Milliseconds 250
}

# 点开第 `$menu` 个顶级菜单（菜单栏每一项宽度固定 60，见 `menu::BAR_ITEM_W`）。
function Open-Menu([int]$menu) {
    Ensure-Focus
    Click-Scale ($menu * $BAR_ITEM_W + 30) ($TITLE_H + 12)
    Start-Sleep -Milliseconds 350
}

# 点弹出层里的第 `$row` 行；`$spec` 是这一菜单的行表（`I` = 命令行，`s` = 分隔线），
# 行高 / 分隔线高与 `menu::POPUP_ROW_H` / `POPUP_SEP_H` 同源。
function Click-PopupRow([int]$menu, [string]$spec, [int]$row) {
    $y = $TITLE_H + $MENU_H
    for ($i = 0; $i -lt $row; $i++) {
        $y += if ($spec[$i] -eq 's') { $POPUP_SEP_H } else { $POPUP_ROW_H }
    }
    $h = if ($spec[$row] -eq 's') { $POPUP_SEP_H } else { $POPUP_ROW_H }
    Click-Scale ($menu * $BAR_ITEM_W + 40) ($y + $h / 2)
    Start-Sleep -Milliseconds 450
}

# 读「停到这一点」对应的那条判据：按**坐标**匹配，并且只看本轮 `park` 之后新增的行。
function Read-DecisionAt([int]$cx, [int]$cy, [int]$fromLine) {
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 100
        if (-not (Test-Path -LiteralPath $log)) { continue }
        $all = @(Get-Content -LiteralPath $log)
        if ($all.Count -le $fromLine) { continue }
        foreach ($line in $all[$fromLine..($all.Count - 1)]) {
            if ($line -match 'client=\((-?\d+),(-?\d+)\) menu=(true|false) ibeam=(true|false) divider=(true|false)') {
                $x = [int]$Matches[1]
                $y = [int]$Matches[2]
                if ([math]::Abs($x - $cx) -le 3 -and [math]::Abs($y - $cy) -le 3) {
                    return @{
                        x       = $x
                        y       = $y
                        menu    = ($Matches[3] -eq 'true')
                        ibeam   = ($Matches[4] -eq 'true')
                        divider = ($Matches[5] -eq 'true')
                    }
                }
            }
        }
    }
    return $null
}

# `$wantIbeam` / `$wantMenu` 传 `$null` = 不断言那一列。
function Check([string]$name, [double]$lx, [double]$ly, $wantIbeam, $wantMenu) {
    $script:checks++
    $cx = [int]($lx * $script:scale)
    $cy = [int]($ly * $script:scale)
    $from = 0
    if (Test-Path -LiteralPath $log) { $from = @(Get-Content -LiteralPath $log).Count }
    Park-Scale $lx $ly
    $d = Read-DecisionAt $cx $cy $from
    if (-not $d) {
        # 再试一次：窗口可能刚被别的窗口盖住、或者真实鼠标还在动（人正用着这台机器）。
        Ensure-Focus
        Park-Scale $lx $ly
        $d = Read-DecisionAt $cx $cy $from
    }
    if (-not $d) {
        # **没收到判据不是通过**：可能是窗口不在前台、光标被子窗口接走，或者这台机器
        # 正被人操作（真实鼠标在动，应用回报的是那个位置）。如实记成 SKIP，并让整轮
        # 失败 —— 否则「什么都没测到」会伪装成「全部符合期望」。
        Write-Output ("  SKIP  {0,-40} 没有收到 (client {1},{2}) 的 WM_SETCURSOR" -f $name, $cx, $cy)
        $script:skips.Add($name)
        return
    }
    $ok = $true
    if ($null -ne $wantIbeam -and $d.ibeam -ne $wantIbeam) { $ok = $false }
    if ($null -ne $wantMenu -and $d.menu -ne $wantMenu) { $ok = $false }
    if ($ok) {
        Write-Output ("  ok    {0,-40} ibeam={1,-5} menu={2,-5}" -f $name, $d.ibeam, $d.menu)
    } else {
        Write-Output ("  FAIL  {0,-40} 期望 ibeam={1} menu={2}，实际 ibeam={3} menu={4}" -f `
            $name, $wantIbeam, $wantMenu, $d.ibeam, $d.menu)
        $script:failures.Add($name)
    }
}

try {
    for ($i = 0; $i -lt 150 -and $script:hwnd -eq [IntPtr]::Zero; $i++) {
        Start-Sleep -Milliseconds 100
        $script:hwnd = [UiCursor]::Find([uint32]$proc.Id)
    }
    if ($script:hwnd -eq [IntPtr]::Zero) { throw '编辑器窗口未出现' }
    [void][UiCursor]::SetWindowPos($script:hwnd, [IntPtr](-1), 10, 10, 1200, 860, 0x0048)
    Start-Sleep -Milliseconds 1500
    Ensure-Focus
    if ([UiCursor]::GetForegroundWindow() -ne $script:hwnd) { throw '窗口未获得前台焦点' }
    $script:scale = [UiCursor]::GetDpiForWindow($script:hwnd) / 96.0
    $cr = New-Object UiCursor+RECT
    [void][UiCursor]::GetClientRect($script:hwnd, [ref]$cr)
    $cw = ($cr.Right - $cr.Left) / $script:scale
    $chh = ($cr.Bottom - $cr.Top) / $script:scale
    Write-Output ("窗口 scale={0} 客户区={1}x{2}（逻辑像素）" -f $script:scale, [int]$cw, [int]$chh)

    # 自检：最长的那张菜单（查看，15 行）必须**不触发** popup_layout 的上翻 / 夹紧，
    # 否则下面的行坐标全部不可信。
    $popupH = 15 * $POPUP_ROW_H + 2 * $POPUP_SEP_H
    if (($TITLE_H + $MENU_H + $popupH) -gt $chh) {
        throw ("客户区只有 {0} 逻辑像素高，放不下 {1} px 的「查看」菜单 —— 行坐标会偏；请把窗口开高一点" -f [int]$chh, $popupH)
    }

    $bodyY = $TITLE_H + $MENU_H + $TOOLBAR_H + 120

    Write-Output '§ 正文与 chrome'
    Shot '0-baseline'
    Check '正文文字列' 400 $bodyY $true $false
    Check '行号槽' 6 $bodyY $false $false
    Check '菜单栏' 30 42 $false $false
    Check '工具栏' 400 69 $false $false
    Check '状态栏' 400 ($chh - 12) $false $false
    Check '标题行（标签带）' 60 12 $false $false

    Write-Output '§ 文件树侧栏（--open-sidebar）'
    Shot '1-tree'
    Check '文件树面板' 100 $bodyY $false $false
    Check '文件树右侧的正文' 400 $bodyY $true $false

    Write-Output '§ 菜单层（点开「文件」）'
    Open-Menu $MENU_FILE
    Shot '2-menu'
    Check '弹出层里的菜单项' 40 ($TITLE_H + $MENU_H + 12) $null $true
    Check '弹出层盖住的正文' 400 $bodyY $null $true
    Check '菜单开着时的菜单栏' 30 42 $false $true
    Close-Overlays
    Check '菜单收起后的正文' 400 $bodyY $true $false

    Write-Output '§ 快速打开（转到 → 快速打开）'
    Open-Menu $MENU_GOTO
    Click-PopupRow $MENU_GOTO 'IsIIIIII' 1
    Start-Sleep -Milliseconds 500
    Shot '3-quickopen'
    Check '输入条那一行（能选字）' 400 ($TITLE_H + $MENU_H + $TOOLBAR_H + 10) $true $false
    Check '候选列表第一行' 400 ($TITLE_H + $MENU_H + $TOOLBAR_H + 45) $false $false
    Close-Overlays

    Write-Output '§ 设置页（工具 → 设置…）'
    Open-Menu $MENU_TOOLS
    Click-PopupRow $MENU_TOOLS 'IsI' 0
    Start-Sleep -Milliseconds 600
    Shot '4-settings'
    Check '设置页里（模态）' 400 $bodyY $false $false
    Close-Overlays

    Write-Output '§ 大纲侧栏（查看 → 大纲）'
    Open-Menu $MENU_VIEW
    Click-PopupRow $MENU_VIEW 'IIIIIIsIIsIIIII' 1
    Start-Sleep -Milliseconds 700
    Shot '5-outline'
    Check '大纲面板' 100 $bodyY $false $false
    Close-Overlays

    Write-Output '§ 预览面板（查看 → 预览）'
    Open-Menu $MENU_VIEW
    Click-PopupRow $MENU_VIEW 'IIIIIIsIIsIIIII' 2
    Start-Sleep -Milliseconds 1000
    Shot '6-preview'
    Check '预览面板' ($cw - 120) $bodyY $false $false
    Check '预览左侧的正文' 200 $bodyY $true $false

    Write-Output ''
    if ($script:failures.Count -gt 0 -or $script:skips.Count -gt 0) {
        Write-Output ("结果：{0} 项检查，{1} 项不符合期望，{2} 项没拿到判据：" -f `
            $script:checks, $script:failures.Count, $script:skips.Count)
        $script:failures | ForEach-Object { Write-Output ("  - 不符合：" + $_) }
        $script:skips | ForEach-Object { Write-Output ("  - 没测到：" + $_) }
        if ($script:skips.Count -gt 0) {
            Write-Output '（没测到 ≠ 通过：窗口可能不在前台、光标被子窗口接走，或这台机器正被人操作 —— 请让桌面空闲后重跑）'
        }
        exit 1
    }
    Write-Output ("结果：{0} 项检查全部符合期望。" -f $script:checks)
}
finally {
    if (-not $proc.HasExited) {
        try { $proc.Kill() } catch { }
        $proc.WaitForExit(3000) | Out-Null
    }
    Get-EventSubscriber -ErrorAction SilentlyContinue | Unregister-Event -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $log) { Remove-Item -LiteralPath $log -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $profileDir) { Remove-Item -LiteralPath $profileDir -Recurse -Force -ErrorAction SilentlyContinue }
}
