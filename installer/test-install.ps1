[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$work = Join-Path $repo ".pdc-tmp\installer-c18-$PID"
$editor = Join-Path $repo 'target\release\editor.exe'
if (-not (Test-Path $editor)) { throw "先构建 target\release\editor.exe" }

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $work | Out-Null
try {
    $payload = Join-Path $work 'payload'
    $install = Join-Path $work 'installed'
    $sandbox = Join-Path $work 'system'
    $workspace = Join-Path $work 'work space'
    New-Item -ItemType Directory -Force -Path $payload, $workspace | Out-Null
    Copy-Item $editor (Join-Path $payload 'editor.exe')
    foreach ($name in 'install.ps1', 'uninstall.ps1', 'pdc.cmd', 'system.ps1') {
        Copy-Item (Join-Path $PSScriptRoot $name) (Join-Path $payload $name)
    }
    Set-Content (Join-Path $payload 'version.txt') '0.1.5-test' -Encoding ascii

    . (Join-Path $PSScriptRoot 'system.ps1')
    Set-PdcSandbox $sandbox
    $originalPath = 'C:\ExistingTool;C:\AnotherTool'
    Save-PdcUserPath $originalPath
    # 已存在的同名 ProgID 不属于这次安装，卸载不能删除。
    Set-PdcRegistryValue 'Software\Classes\.txt\OpenWithProgids' 'ProjectDocs.Document' ''
    Set-PdcRegistryValue 'Software\Classes\.txt\OpenWithProgids' 'Other.Document' ''
    Set-PdcRegistryValue 'Software\Classes\.txt' '(Default)' 'Other.Document'

    & (Join-Path $payload 'install.ps1') -Quiet -InstallDir $install -SandboxDir $sandbox | Out-Null
    Assert-True (Test-Path (Join-Path $install 'editor.exe')) '安装后缺少 editor.exe'
    Assert-True (Test-Path (Join-Path $install 'pdc.cmd')) '安装后缺少 pdc 命令'
    $path = Get-PdcUserPath
    Assert-True ($path.StartsWith($originalPath)) '安装不能删除已有 PATH'
    Assert-True (@($path -split ';' | Where-Object { $_ -ieq $install }).Count -eq 1) '安装目录必须进入 PATH'
    $registry = Get-PdcSandboxRegistry
    $command = $registry['Software\Classes\Directory\shell\ProjectDocs\command::(Default)']
    Assert-True ($command.Contains('%V') -and $command.Contains('editor.exe')) '文件夹右键必须传递 %V 给 editor'
    Assert-True ($registry.Contains('Software\Classes\Directory\Background\shell\ProjectDocs\command::(Default)')) '缺少目录背景入口'
    Assert-True ($registry['Software\Classes\.txt::(Default)'] -eq 'ProjectDocs.Document') 'TXT 默认关联必须指向 ProjectDocs'
    Assert-True ($registry['Software\Classes\.rs::(Default)'] -eq 'ProjectDocs.Document') 'Rust 默认关联必须指向 ProjectDocs'
    Assert-True ($registry['Software\Classes\ProjectDocs.Document\shell\open\command::(Default)'].Contains('%1')) '默认关联命令必须传递文件路径'
    Assert-True ($registry['Software\Classes\ProjectDocs.Document\Capabilities\FileAssociations::.rs'] -eq 'ProjectDocs.Document') '默认应用能力表缺少 Rust 类型'
    Assert-True ((Get-PdcState $install).path_added) '必须记录 PATH 是本安装器添加的'

    # 子进程只拿沙箱 PATH 和测试用户目录；真实执行 editor .，不触碰真实系统配置。
    $psi = [Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = 'cmd.exe'
    $psi.WorkingDirectory = $workspace
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.Environment['PATH'] = "$(Get-PdcUserPath);$env:PATH"
    $psi.Environment['LOCALAPPDATA'] = Join-Path $work 'LocalAppData'
    $psi.Environment['APPDATA'] = Join-Path $work 'AppData'
    $psi.ArgumentList.Add('/d')
    $psi.ArgumentList.Add('/s')
    $psi.ArgumentList.Add('/c')
    $psi.ArgumentList.Add('editor --quit-after-first-frame --json .')
    $process = [Diagnostics.Process]::Start($psi)
    $stdout = $process.StandardOutput.ReadToEnd()
    $stderr = $process.StandardError.ReadToEnd()
    $process.WaitForExit()
    Assert-True ($process.ExitCode -eq 0) "新终端中的 editor . 失败：$stdout $stderr"
    $report = $stdout | ConvertFrom-Json
    Assert-True ($report.ok -and $report.window) 'editor . 没有完成真实窗口打开'

    $psi.WorkingDirectory = $work
    $psi.ArgumentList.Clear()
    $psi.Arguments = "/d /c pdc --quit-after-first-frame --json `"$workspace`" --wait"
    $process = [Diagnostics.Process]::Start($psi)
    $stdout = $process.StandardOutput.ReadToEnd()
    $stderr = $process.StandardError.ReadToEnd()
    $process.WaitForExit()
    Assert-True ($process.ExitCode -eq 0) "新终端中的 pdc 目录命令失败：$stdout $stderr"
    $report = $stdout | ConvertFrom-Json
    Assert-True ($report.ok -and $report.window) 'pdc 没有完成真实窗口打开'
    Assert-True ($report.path -eq $workspace) 'pdc 没有正确转发带空格的目录路径'

    $psi.WorkingDirectory = $workspace
    $psi.Arguments = '/d /c pdc --quit-after-first-frame --json .'
    $process = [Diagnostics.Process]::Start($psi)
    $stdout = $process.StandardOutput.ReadToEnd()
    $stderr = $process.StandardError.ReadToEnd()
    $process.WaitForExit()
    Assert-True ($process.ExitCode -eq 0) "普通 pdc . 调用失败：$stdout $stderr"
    $report = $stdout | ConvertFrom-Json
    Assert-True ($report.ok -and $report.window) '不带 --wait 的 pdc . 没有完成真实窗口打开'
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        $children = @(Get-Process editor -ErrorAction SilentlyContinue | Where-Object {
            try { $_.Path -eq (Join-Path $install 'editor.exe') } catch { $false }
        })
        if ($children.Count -eq 0) { break }
        Start-Sleep -Milliseconds 50
    } while ([DateTime]::UtcNow -lt $deadline)
    Assert-True ($children.Count -eq 0) '普通 pdc . 启动的自测窗口没有退出'

    & (Join-Path $payload 'install.ps1') -Quiet -InstallDir $install -SandboxDir $sandbox | Out-Null
    Assert-True (@((Get-PdcUserPath) -split ';' | Where-Object { $_ -ieq $install }).Count -eq 1) '覆盖安装不能重复添加 PATH'
    $txtAssociation = @((Get-PdcState $install).association_values | Where-Object { $_.path -eq 'Software\Classes\.txt' })[0]
    Assert-True ($txtAssociation.existed -and $txtAssociation.previous_value -eq 'Other.Document') '覆盖安装不能覆盖关联的原始备份'

    Set-PdcRegistryValue 'Software\Classes\.rs' '(Default)' 'UserChanged.Document'
    Set-Content (Join-Path $install 'keep.txt') '用户放在安装目录的文件' -Encoding utf8
    & (Join-Path $install 'uninstall.ps1') -Quiet -Target $install -SandboxDir $sandbox | Out-Null
    Assert-True ((Get-PdcUserPath) -eq $originalPath) '卸载后 PATH 必须恢复原值'
    Assert-True (-not (Test-Path (Join-Path $install 'editor.exe'))) '卸载必须删除程序'
    Assert-True (-not (Test-Path (Join-Path $install 'pdc.cmd'))) '卸载必须删除 pdc 命令'
    Assert-True (Test-Path (Join-Path $install 'keep.txt')) '卸载不能递归删除用户文件'
    Assert-True (-not (Test-Path (Join-Path $sandbox 'Desktop\ProjectDocs.lnk'))) '桌面快捷方式未删除'
    $registry = Get-PdcSandboxRegistry
    Assert-True (-not ($registry.Contains('Software\Classes\Directory\shell\ProjectDocs\command::(Default)'))) "文件夹右键未删除：$($registry.Keys -join ', ')"
    Assert-True (-not ($registry.Contains('Software\Classes\.rs\OpenWithProgids::ProjectDocs.Document'))) '本次创建的 ProgID 未删除'
    Assert-True ($registry.Contains('Software\Classes\.txt\OpenWithProgids::ProjectDocs.Document')) '预先存在的 ProgID 被误删'
    Assert-True ($registry.Contains('Software\Classes\.txt\OpenWithProgids::Other.Document')) '其它程序的 ProgID 被误删'
    Assert-True ($registry['Software\Classes\.txt::(Default)'] -eq 'Other.Document') '卸载没有恢复 TXT 原默认关联'
    Assert-True (-not $registry.Contains('Software\Classes\.md::(Default)')) '卸载没有移除本次创建的 Markdown 默认关联'
    Assert-True ($registry['Software\Classes\.rs::(Default)'] -eq 'UserChanged.Document') '卸载覆盖了用户后来修改的默认关联'

    $preexisting = Join-Path $work 'path-preexisting'
    Save-PdcUserPath "$originalPath;$preexisting"
    & (Join-Path $payload 'install.ps1') -Quiet -InstallDir $preexisting -SandboxDir $sandbox | Out-Null
    Assert-True (-not (Get-PdcState $preexisting).path_added) '已有 PATH 不能记成安装器所建'
    & (Join-Path $preexisting 'uninstall.ps1') -Quiet -Target $preexisting -SandboxDir $sandbox | Out-Null
    Assert-True (@((Get-PdcUserPath) -split ';' | Where-Object { $_ -ieq $preexisting }).Count -eq 1) '卸载误删了用户预先添加的 PATH'

    'C18 沙箱验收通过：安装 → 新进程 editor . 与 pdc <目录> → 覆盖升级 → 选择性卸载。'
} finally {
    Set-PdcSandbox ''
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
