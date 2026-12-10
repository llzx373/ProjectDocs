Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$script:PdcSandbox = $null

function Set-PdcSandbox([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) {
        $script:PdcSandbox = $null
        return
    }
    $script:PdcSandbox = [IO.Path]::GetFullPath($Path)
    New-Item -ItemType Directory -Force -Path $script:PdcSandbox | Out-Null
}

function Get-PdcState([string]$InstallDir) {
    $path = Join-Path $InstallDir 'install-state.json'
    if (Test-Path $path) {
        $saved = Get-Content $path -Raw | ConvertFrom-Json
        $associations = @()
        if ($null -ne $saved.PSObject.Properties['association_values']) {
            $associations = @($saved.association_values)
        }
        return [ordered]@{
            path_added = [bool]$saved.path_added
            progid_values = @($saved.progid_values)
            association_values = $associations
        }
    }
    [ordered]@{ path_added = $false; progid_values = @(); association_values = @() }
}

function Save-PdcState([string]$InstallDir, $State) {
    $State | ConvertTo-Json | Set-Content (Join-Path $InstallDir 'install-state.json') -Encoding utf8
}

function Get-PdcUserPath {
    if ($null -ne $script:PdcSandbox) {
        $path = Join-Path $script:PdcSandbox 'path.txt'
        if (Test-Path $path) { return [IO.File]::ReadAllText($path) }
        return ''
    }
    [Environment]::GetEnvironmentVariable('Path', 'User')
}

function Save-PdcUserPath([string]$Value) {
    if ($null -ne $script:PdcSandbox) {
        [IO.File]::WriteAllText((Join-Path $script:PdcSandbox 'path.txt'), $Value)
        return
    }
    [Environment]::SetEnvironmentVariable('Path', $Value, 'User')
}

function Add-PdcInstallPath([string]$Directory, [bool]$PreviouslyAdded) {
    $full = [IO.Path]::GetFullPath($Directory).TrimEnd('\')
    $current = Get-PdcUserPath
    $exists = @($current -split ';' | Where-Object {
        $_.Trim().TrimEnd('\') -ieq $full
    }).Count -gt 0
    if (-not $exists) {
        $next = if ([string]::IsNullOrEmpty($current)) { $full } else { "$current;$full" }
        Save-PdcUserPath $next
    }
    if ($null -eq $script:PdcSandbox) {
        $env:Path = "$env:PATH;$full"
        Publish-PdcEnvironmentChange
    }
    $exists -and $PreviouslyAdded -or -not $exists
}

function Remove-PdcInstallPath([string]$Directory) {
    $full = [IO.Path]::GetFullPath($Directory).TrimEnd('\')
    $remaining = @((Get-PdcUserPath) -split ';' | Where-Object {
        -not [string]::IsNullOrWhiteSpace($_) -and $_.Trim().TrimEnd('\') -ine $full
    })
    Save-PdcUserPath ($remaining -join ';')
    if ($null -eq $script:PdcSandbox) { Publish-PdcEnvironmentChange }
}

function Publish-PdcEnvironmentChange {
    if ($null -ne $script:PdcSandbox) { return }
    # **不能在这里同步广播（2026-12-10 的真缺陷）**
    #
    # `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE, …, 5000)` 是**逐个**
    # 顶层窗口发送的：桌面上窗口一多（或有一个不响应的窗口），这次调用会把安装
    # 从「两秒」拖成「好几分钟」—— 实测就卡在 `Add-PdcInstallPath` 之后，
    # 用户看到的是「安装程序没反应」。
    #
    # 环境变量提示只是为了让**新开的终端**拿到 `pdc`，晚几秒完全没关系，
    # 但它不该拖住安装。所以把它丢给一个隐藏的子进程去做，安装器立刻返回。
    $broadcast = @'
Add-Type -Namespace ProjectDocs -Name Environment -MemberDefinition @"
[DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint msg,
    System.IntPtr wParam, string lParam, uint flags, uint timeout, out System.IntPtr result);
"@
$result = [IntPtr]::Zero
[void][ProjectDocs.Environment]::SendMessageTimeout(
    [IntPtr]0xffff, 0x001A, [IntPtr]::Zero, 'Environment', 2, 5000, [ref]$result)
'@
    $shell = (Get-Process -Id $PID).Path
    if ($shell) {
        Start-Process -FilePath $shell -WindowStyle Hidden `
            -ArgumentList '-NoProfile', '-NonInteractive', '-WindowStyle', 'Hidden', '-Command', $broadcast `
            -ErrorAction SilentlyContinue | Out-Null
    }
}

function Convert-PdcRegistryPath([string]$Path) {
    if ($null -eq $script:PdcSandbox) { return "HKCU:\$Path" }
    $Path
}

function Get-PdcSandboxRegistry {
    $values = [ordered]@{}
    $path = Join-Path $script:PdcSandbox 'registry.json'
    if (Test-Path $path) {
        $saved = Get-Content $path -Raw | ConvertFrom-Json
        foreach ($property in $saved.PSObject.Properties) {
            $values[$property.Name] = [string]$property.Value
        }
    }
    $values
}

function Save-PdcSandboxRegistry($Values) {
    $Values | ConvertTo-Json | Set-Content (Join-Path $script:PdcSandbox 'registry.json') -Encoding utf8
}

function Test-PdcRegistryValue([string]$Path, [string]$Name) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        return $values.Contains("$Path::$Name")
    }
    $item = Get-Item -Path (Convert-PdcRegistryPath $Path) -ErrorAction SilentlyContinue
    if ($null -eq $item) { return $false }
    if ($Name -eq '(Default)') { return @($item.GetValueNames()) -contains '' }
    $null -ne $item.PSObject.Properties[$Name]
}

function Set-PdcRegistryValue([string]$Path, [string]$Name, [string]$Value, [ValidateSet('String', 'DWord')][string]$Kind = 'String') {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        $values["$Path::$Name"] = $Value
        Save-PdcSandboxRegistry $values
        return
    }
    $target = Convert-PdcRegistryPath $Path
    # **只在键不存在时创建（2026-12-10 的真缺陷）**
    #
    # 以前这里无条件 `New-Item -Force -Path $target`。对**已存在**的注册表键，
    # `New-Item -Force` 会把它的值**全部清空**再重建 —— 于是同一个键上写第二个
    # 值时，第一个就没了。实测（本机）：
    #
    # ```text
    # 设置 A=first 之后属性: [A]
    # 再 New-Item -Force 同一路径后属性: []      ← A 被清掉
    # ```
    #
    # 后果：卸载项最后只剩 `EstimatedSize`（DisplayName / InstallLocation /
    # UninstallString 全空）；`Directory\shell\ProjectDocs` 只剩 `command`，
    # 右键菜单的标题与图标丢失。所以这里改成「缺了才建」。
    if (-not (Test-Path -Path $target)) {
        New-Item -Path $target -Force | Out-Null
    }
    if ($Name -eq '(Default)') {
        Set-Item -Path $target -Value $Value
    } else {
        # **回归修复（2026-12-10）**：`EstimatedSize` / `NoModify` / `NoRepair` 是
        # DWORD。以前 install.ps1 直接 `Set-ItemProperty ... -Type DWord` 绕过本函数，
        # 于是沙箱测试把**真实**的卸载项改成了临时目录（见 install.ps1 的注释）。
        New-ItemProperty -Path $target -Name $Name -Value $Value -PropertyType $Kind -Force | Out-Null
    }
}

function Get-PdcRegistryValue([string]$Path, [string]$Name) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        $key = "$Path::$Name"
        if ($values.Contains($key)) { return [string]$values[$key] }
        return $null
    }
    $item = Get-Item -Path (Convert-PdcRegistryPath $Path) -ErrorAction SilentlyContinue
    if ($null -eq $item) { return $null }
    if ($Name -eq '(Default)') { return [string]$item.GetValue('') }
    return [string]$item.GetValue($Name)
}

function Remove-PdcRegistryValue([string]$Path, [string]$Name) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        $values.Remove("$Path::$Name")
        Save-PdcSandboxRegistry $values
        return
    }
    if ($Name -eq '(Default)') {
        $item = Get-Item -Path (Convert-PdcRegistryPath $Path) -ErrorAction SilentlyContinue
        if ($null -ne $item) { $item.DeleteValue('', $false) }
        return
    }
    Remove-ItemProperty -Path (Convert-PdcRegistryPath $Path) -Name $Name -Force -ErrorAction SilentlyContinue
}

function Remove-PdcRegistryKey([string]$Path) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        foreach ($key in @($values.Keys)) {
            if ($key.StartsWith("$Path::", [StringComparison]::OrdinalIgnoreCase) -or
                $key.StartsWith("$Path\", [StringComparison]::OrdinalIgnoreCase)) {
                $values.Remove($key)
            }
        }
        Save-PdcSandboxRegistry $values
        return
    }
    Remove-Item -Path (Convert-PdcRegistryPath $Path) -Recurse -Force -ErrorAction SilentlyContinue
}

function Get-PdcFileExtensions {
    @(
        '.txt', '.md', '.markdown', '.mdx', '.rst', '.log', '.lock',
        '.rs', '.toml', '.json', '.jsonc', '.json5', '.yaml', '.yml',
        '.py', '.pyi', '.pyw', '.js', '.mjs', '.jsx', '.ts', '.tsx',
        '.c', '.h', '.cc', '.cpp', '.cxx', '.hpp', '.cs', '.go', '.java',
        '.kt', '.kts', '.scala', '.swift', '.rb', '.php', '.lua', '.dart', '.zig',
        '.html', '.htm', '.css', '.scss', '.vue', '.xml', '.sql',
        '.ini', '.cfg', '.conf', '.csv', '.tsv', '.diff', '.patch',
        '.sh', '.bash', '.zsh', '.ps1', '.bat', '.cmd',
        '.proto', '.graphql', '.gql', '.tex'
    )
}

function Publish-PdcAssociationChange {
    if ($null -ne $script:PdcSandbox) { return }
    if (-not ('ProjectDocs.ShellNative' -as [type])) {
        Add-Type -Namespace ProjectDocs -Name ShellNative -MemberDefinition @'
[DllImport("shell32.dll")]
public static extern void SHChangeNotify(uint eventId, uint flags, System.IntPtr item1, System.IntPtr item2);
'@
    }
    [ProjectDocs.ShellNative]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Register-PdcShell([string]$Editor, $State) {
    $label = '使用 ProjectDocs 查看'
    foreach ($kind in 'Directory\shell\ProjectDocs', 'Directory\Background\shell\ProjectDocs') {
        Set-PdcRegistryValue "Software\Classes\$kind" '(Default)' $label
        Set-PdcRegistryValue "Software\Classes\$kind" 'Icon' $Editor
        Set-PdcRegistryValue "Software\Classes\$kind\command" '(Default)' "`"$Editor`" `"%V`""
    }
    Set-PdcRegistryValue 'Software\Classes\ProjectDocs.Document' '(Default)' 'ProjectDocs 文本与代码'
    Set-PdcRegistryValue 'Software\Classes\ProjectDocs.Document\DefaultIcon' '(Default)' "$Editor,0"
    Set-PdcRegistryValue 'Software\Classes\ProjectDocs.Document\shell\open\command' '(Default)' "`"$Editor`" `"%1`""

    $capabilities = 'Software\Classes\ProjectDocs.Document\Capabilities'
    Set-PdcRegistryValue $capabilities 'ApplicationName' 'ProjectDocs'
    Set-PdcRegistryValue $capabilities 'ApplicationDescription' '快速查看文本、代码与 Markdown 文档'
    Set-PdcRegistryValue 'Software\RegisteredApplications' 'ProjectDocs' $capabilities

    $created = @($State.progid_values)
    $associations = @($State.association_values)
    foreach ($extension in Get-PdcFileExtensions) {
        $openWithPath = "Software\Classes\$extension\OpenWithProgids"
        $name = 'ProjectDocs.Document'
        if (-not (Test-PdcRegistryValue $openWithPath $name)) {
            Set-PdcRegistryValue $openWithPath $name ''
            if ($created -notcontains "$openWithPath::$name") { $created += "$openWithPath::$name" }
        }

        $extensionPath = "Software\Classes\$extension"
        Set-PdcRegistryValue "$capabilities\FileAssociations" $extension $name
        if (-not @($associations | Where-Object { $_.path -ieq $extensionPath }).Count) {
            $existed = Test-PdcRegistryValue $extensionPath '(Default)'
            $previous = Get-PdcRegistryValue $extensionPath '(Default)'
            $associations += [ordered]@{
                path = $extensionPath
                existed = [bool]$existed
                previous_value = $previous
            }
        }
        Set-PdcRegistryValue $extensionPath '(Default)' $name
    }
    $State.progid_values = $created
    $State.association_values = $associations
    Publish-PdcAssociationChange
    $State
}

function Unregister-PdcShell($State) {
    Remove-PdcRegistryKey 'Software\Classes\Directory\shell\ProjectDocs'
    Remove-PdcRegistryKey 'Software\Classes\Directory\Background\shell\ProjectDocs'
    Remove-PdcRegistryKey 'Software\Classes\ProjectDocs.Document'
    Remove-PdcRegistryValue 'Software\RegisteredApplications' 'ProjectDocs'
    foreach ($entry in @($State.progid_values)) {
        $split = $entry.LastIndexOf('::')
        if ($split -gt 0) {
            Remove-PdcRegistryValue $entry.Substring(0, $split) $entry.Substring($split + 2)
        }
    }
    foreach ($association in @($State.association_values)) {
        if ($null -eq $association) { continue }
        $path = [string]$association.path
        $current = Get-PdcRegistryValue $path '(Default)'
        if ($current -ine 'ProjectDocs.Document') { continue }
        if ([bool]$association.existed) {
            Set-PdcRegistryValue $path '(Default)' ([string]$association.previous_value)
        } else {
            Remove-PdcRegistryValue $path '(Default)'
        }
    }
    Publish-PdcAssociationChange
}
