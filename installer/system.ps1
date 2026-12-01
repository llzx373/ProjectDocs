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
        return [ordered]@{
            path_added = [bool]$saved.path_added
            progid_values = @($saved.progid_values)
        }
    }
    [ordered]@{ path_added = $false; progid_values = @() }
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
    Add-Type -Namespace ProjectDocs -Name Environment -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint msg,
    System.IntPtr wParam, string lParam, uint flags, uint timeout, out System.IntPtr result);
'@
    $result = [IntPtr]::Zero
    [void][ProjectDocs.Environment]::SendMessageTimeout(
        [IntPtr]0xffff, 0x001A, [IntPtr]::Zero, 'Environment', 2, 5000, [ref]$result)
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
    $null -ne $item -and $null -ne $item.PSObject.Properties[$Name]
}

function Set-PdcRegistryValue([string]$Path, [string]$Name, [string]$Value) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        $values["$Path::$Name"] = $Value
        Save-PdcSandboxRegistry $values
        return
    }
    $target = Convert-PdcRegistryPath $Path
    New-Item -Force -Path $target | Out-Null
    if ($Name -eq '(Default)') {
        Set-Item -Path $target -Value $Value
    } else {
        Set-ItemProperty -Path $target -Name $Name -Value $Value
    }
}

function Remove-PdcRegistryValue([string]$Path, [string]$Name) {
    if ($null -ne $script:PdcSandbox) {
        $values = Get-PdcSandboxRegistry
        $values.Remove("$Path::$Name")
        Save-PdcSandboxRegistry $values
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

function Register-PdcShell([string]$Editor, $State) {
    $label = '使用 ProjectDocs 查看'
    foreach ($kind in 'Directory\shell\ProjectDocs', 'Directory\Background\shell\ProjectDocs') {
        Set-PdcRegistryValue "Software\Classes\$kind" '(Default)' $label
        Set-PdcRegistryValue "Software\Classes\$kind" 'Icon' $Editor
        Set-PdcRegistryValue "Software\Classes\$kind\command" '(Default)' "`"$Editor`" `"%V`""
    }
    Set-PdcRegistryValue 'Software\Classes\ProjectDocs.Document' '(Default)' 'ProjectDocs 文本与代码'
    Set-PdcRegistryValue 'Software\Classes\ProjectDocs.Document\shell\open\command' '(Default)' "`"$Editor`" `"%1`""
    $created = @($State.progid_values)
    foreach ($extension in '.txt', '.md', '.markdown', '.rs', '.toml', '.json', '.py', '.js', '.ts', '.c', '.h', '.cpp', '.cs', '.go', '.java', '.yaml', '.yml') {
        $path = "Software\Classes\$extension\OpenWithProgids"
        $name = 'ProjectDocs.Document'
        if (-not (Test-PdcRegistryValue $path $name)) {
            Set-PdcRegistryValue $path $name ''
            if ($created -notcontains "$path::$name") { $created += "$path::$name" }
        }
    }
    $State.progid_values = $created
    $State
}

function Unregister-PdcShell($State) {
    Remove-PdcRegistryKey 'Software\Classes\Directory\shell\ProjectDocs'
    Remove-PdcRegistryKey 'Software\Classes\Directory\Background\shell\ProjectDocs'
    Remove-PdcRegistryKey 'Software\Classes\ProjectDocs.Document'
    foreach ($entry in @($State.progid_values)) {
        $split = $entry.LastIndexOf('::')
        if ($split -gt 0) {
            Remove-PdcRegistryValue $entry.Substring(0, $split) $entry.Substring($split + 2)
        }
    }
}
