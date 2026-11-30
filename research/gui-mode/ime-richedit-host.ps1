# 参照宿主：把当前输入法拿到**RichEdit**（`RichTextBox`）里试打中文。
#
# 为什么是 `RichTextBox` 而不是 `TextBox`
# -------------------------------------
# `TextBox` 底下是 Win32 `EDIT` 控件 —— 只会 IMM32/CUAS。
# `RichTextBox` 底下是 `riched20.dll`：它**自己实现了 `ITextStoreACP`**，是微软提供的
# 一个真正的 TSF 文本服务宿主。于是这个脚本就是一个「与本编辑器无关的 TSF 宿主」参照物：
#   · 这里能打出中文、本编辑器打不出 → 本编辑器缺东西；
#   · 这里也打不出中文          → 这台机器/这个会话里该输入法本身不灵。
#
# 为什么用 `Application::Run` + 定时器 + `SendKeys`
#   `DoEvents()` 空转那版实测连纯 ASCII 都收不到（实验无效）。`Application::Run` 是真正
#   的消息循环；`SendKeys` 从有消息循环的线程里投递，才是「用户在打字」的等价物。
param(
    [string]$Out = '',
    [int]$KeyDelayMs = 0
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

if (-not $Out) { $Out = Join-Path (Get-Location) '.pdc-tmp\ime\richedit-result.txt' }
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Out) | Out-Null

$form = New-Object System.Windows.Forms.Form
$form.Text = 'ProjectDocs IME 参照宿主（RichEdit / TSF）'
$form.Width = 900
$form.Height = 320
$form.StartPosition = 'CenterScreen'
$form.TopMost = $true

$box = New-Object System.Windows.Forms.RichTextBox
$box.Dock = 'Fill'
$box.Font = New-Object System.Drawing.Font 'Microsoft YaHei UI', 20
$box.Text = ''
$form.Controls.Add($box)

$script:stage = 0
$script:result = 'not-started'

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 250
$timer.Add_Tick({
    $script:stage++
    $ms = $script:stage * 250
    if ($ms -eq 500) {
        $form.Activate()
        $box.Focus()
        $script:result = 'focused'
    }
    elseif ($ms -eq 1000) {
        # 逐字发（`SendKeys` 从有消息循环的线程里发，等于用户在敲）。
        foreach ($ch in 'nihao ') {
            [System.Windows.Forms.SendKeys]::SendWait($ch)
            Start-Sleep -Milliseconds 120
        }
        $script:result = 'sent'
    }
    elseif ($ms -eq 3000) {
        $script:result = "text=[$($box.Text)]"
        $text = $box.Text
        [System.IO.File]::WriteAllText($Out, $script:result, (New-Object System.Text.UTF8Encoding $false))
        $timer.Stop()
        $form.Close()
    }
})
$form.Add_Shown({ $box.Focus() })
[System.Windows.Forms.Application]::Run($form)
Write-Output $script:result
