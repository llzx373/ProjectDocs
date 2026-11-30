<#
.SYNOPSIS
    给 editor.exe 做 Authenticode 签名，并把签名证书装进「受信任的发布者」——
    让 Windows 不再显示「未知发布者」。

.DESCRIPTION
    # 「未知发布者」到底是谁在说

    双击一个 exe 时可能弹两个**不同的**对话框，它们都显示「发布者」，判据却完全不同：

    | 对话框 | 判据 | 本脚本管不管 |
    |---|---|---|
    | 「你要允许此应用对你的设备进行更改吗」（UAC） | 清单里的 `requestedExecutionLevel` | 不管 —— 本程序是 `asInvoker`，本来就不该弹 UAC |
    | 「打开文件 - 安全警告／发布者：未知发布者」 | exe 的 **Authenticode 签名** + 文件的 `Zone.Identifier` 标记 | **管** |

    第二个对话框里「发布者」那一行取自 exe 的数字签名；没有签名就写「未知发布者」。
    它由 Windows 的附件管理器在 `ShellExecute` **之前**弹出 —— 程序自己抢不到前面
    （`crates/shell/src/motw.rs` 那条「启动时删掉自己的 Zone.Identifier」只能管
    「第二次起不再问」，管不了第一次，也管不了别人机器上那一份）。

    # 两条路，本脚本走的是第二条

    | 做法 | 效果 | 代价 |
    |---|---|---|
    | 买 OV / EV 代码签名证书 | **任何**机器都不再显示「未知发布者」；EV 还能立刻建立 SmartScreen 信誉 | 付费 + 企业资质 |
    | **自签名 + 装进「受信任的发布者」** | **本机**（以及任何照本脚本装过证书的机器）不再显示「未知发布者」，发布者显示为证书里的名字 | 只对装过证书的机器生效 |

    本脚本做第二条：生成一张**自签名代码签名证书**（EKU = Code Signing），私钥存成本机
    PFX 复用；把证书装进 `CurrentUser` 的 `My` / `TrustedPublisher` / `Root` 三个存储；
    再用它签 exe。

    # 为什么三个存储都要装

    | 存储 | 作用 | 少了它会怎样 |
    |---|---|---|
    | `My` | 本机自己的证书（带私钥的那一份的来源）| 每次都要从 PFX 载入（能用，只是没缓存） |
    | `TrustedPublisher` | 「这个**发布者**我信」—— 附件管理器据此不再问 | 仍然弹「未知发布者」 |
    | `Root` | 自签名证书的签发者就是它自己，链根必须可信 | `Get-AuthenticodeSignature` 报 `UnknownError`，签名显示为**无效** |

    # 为什么装 Root 会弹一次「安全警告」

    把任意证书塞进「受信任的根证书颁发机构」等于让它能冒充任何网站 ——
    Windows 因此**强制**弹一次确认框（`CurrentUser` 下也一样，非管理员改不了这条）。
    本脚本用 `certutil` 装，并在等它的同时**自动点「是」**（见 `Install-UserRoot`）：
    证书是我们自己刚生成的，内容与用途都在这里写清楚了，不需要人再确认一遍。

.PARAMETER Exe
    要签的文件。缺省 `target\release\editor.exe`。

.PARAMETER ExportCer
    额外把公钥证书（.cer）导出到这个路径，给**别的机器**用。

.PARAMETER SkipRoot
    不往 `Root` 里装（签名会变成「链不受信」—— 只在排查问题时用）。

.PARAMETER WhatIfOnly
    只打印将要做什么，不改任何东西。

.EXAMPLE
    .\sign.ps1                      # 签名 target\release\editor.exe
    .\sign.ps1 -Exe dist\ProjectDocs-0.1.0-win64\editor.exe
    .\sign.ps1 -ExportCer certs\ProjectDocs-CodeSigning.cer

.NOTES
    这是**本机开发 / 发行用**的自签名证书，不是 CA 签发品：
      · 它不能让**别人**的机器默认信任你 —— 那需要付费证书；
      · PFX 里有私钥，放在 `%LOCALAPPDATA%\ProjectDocs\codesign\`，不进仓库、不随包分发。
    别的机器要信任本包，把导出的 .cer 装进**它自己的** `TrustedPublisher` 与 `Root` 即可
    （命令见脚本最后一节的输出）。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [string]$ExportCer = '',
    [switch]$SkipRoot,
    [switch]$WhatIfOnly
)

$ErrorActionPreference = 'Stop'

$repo = $PSScriptRoot
if ($Exe -eq '') { $Exe = Join-Path $repo 'target\release\editor.exe' }
if (-not (Test-Path $Exe)) { throw "找不到要签名的文件：$Exe" }
$Exe = (Resolve-Path $Exe).Path

$subject = 'CN=ProjectDocs Editor (self-signed), O=ProjectDocs, C=CN'
$storeDir = Join-Path $env:LOCALAPPDATA 'ProjectDocs\codesign'
$pfxPath = Join-Path $storeDir 'codesign.pfx'
$cerPath = Join-Path $storeDir 'ProjectDocs-CodeSigning.cer'
# 本机开发证书：口令只是防止误拷，不是保密手段。
# 不用 %TEMP% —— 本机的 TEMP 写入会被拒（见 .gitignore 里那段说明）。
$pfxPassword = 'projectdocs-local-dev'

function Write-Step([string]$s) { Write-Host "  $s" }
function Write-Head([string]$s) { Write-Host "`n=== $s ===" -ForegroundColor Cyan }

# ── 装 Root 时自动确认那个「安全警告」框 ─────────────────────────────
# 为什么需要：`certutil -addstore Root` 对非管理员用户**一定会**弹一次确认框，
# 而脚本不能等一个人来点。这里在等 certutil 的同时盯着那个对话框，出现就点「是」。
Add-Type -Namespace PDCert -Name Native -MemberDefinition @'
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, System.IntPtr w, System.IntPtr l);
public delegate bool EnumProc(IntPtr h, IntPtr p);
'@

function Find-CertConsentDialog {
    $script:pdcDlg = [IntPtr]::Zero
    $cb = [PDCert.Native+EnumProc]{
        param($h, $p)
        if ([PDCert.Native]::IsWindowVisible($h)) {
            $cls = New-Object System.Text.StringBuilder 128
            [void][PDCert.Native]::GetClassNameW($h, $cls, 128)
            $txt = New-Object System.Text.StringBuilder 256
            [void][PDCert.Native]::GetWindowTextW($h, $txt, 256)
            # 「安全警告」/「Security Warning」
            if ($cls.ToString() -eq '#32770' -and ($txt.ToString() -eq '安全警告' -or $txt.ToString() -eq 'Security Warning')) {
                $script:pdcDlg = $h
            }
        }
        return $true
    }
    [void][PDCert.Native]::EnumWindows($cb, [IntPtr]::Zero)
    return $script:pdcDlg
}

function Install-UserStore([string]$store, [string]$file) {
    $out = & certutil -user -addstore -f $store $file 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "certutil -addstore $store 失败（退出码 $LASTEXITCODE）：`n$out"
    }
}

function Install-UserRoot([string]$file) {
    $p = Start-Process certutil -ArgumentList @('-user', '-addstore', '-f', 'Root', $file) -PassThru -WindowStyle Hidden
    $confirmed = 0
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 250
        if ($p.HasExited) { break }
        $dlg = Find-CertConsentDialog
        if ($dlg -ne [IntPtr]::Zero) {
            # WM_COMMAND + IDYES(6)：对话框上的「是(Y)」
            [void][PDCert.Native]::PostMessageW($dlg, 0x0111, [System.IntPtr]6, [System.IntPtr]::Zero)
            $confirmed++
            Start-Sleep -Milliseconds 400
        }
    }
    if (-not $p.HasExited) { try { $p.Kill() } catch {} ; throw 'certutil 装 Root 超时（确认框没被处理）' }
    if ($p.ExitCode -ne 0) { throw "certutil -addstore Root 失败（退出码 $($p.ExitCode)）" }
    return $confirmed
}

Write-Head '① 找到 / 生成代码签名证书'

$cert = $null
$existing = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert -ErrorAction SilentlyContinue |
    Where-Object { $_.Subject -eq $subject } |
    Sort-Object NotAfter -Descending |
    Select-Object -First 1
if ($existing) {
    $cert = $existing
    Write-Step "复用已安装的证书：$($cert.Thumbprint)  到期=$($cert.NotAfter.ToString('yyyy-MM-dd'))"
} elseif (Test-Path $pfxPath) {
    $flags = [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::Exportable -bor `
        [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::PersistKeySet
    $cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($pfxPath, $pfxPassword, $flags)
    Write-Step "从 PFX 载入：$pfxPath  $($cert.Thumbprint)"
} else {
    Write-Step '本机还没有这张证书 —— 生成一张自签名代码签名证书（3072 位 RSA / SHA-256 / 5 年）'
    # PowerShell 7 没有 `New-SelfSignedCertificate`（那是 Windows PowerShell 的 PKI 模块），
    # 而 `CertificateRequest` 两边都有。
    $rsa = [System.Security.Cryptography.RSA]::Create(3072)
    $req = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
        $subject,
        $rsa,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
    # ① EKU = Code Signing（1.3.6.1.5.5.7.3.3）—— 少了它证书不能用来签 exe
    $eku = [System.Security.Cryptography.OidCollection]::new()
    [void]$eku.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
    [void]$req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($eku, $false))
    # ② KeyUsage = DigitalSignature
    [void]$req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
            [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature, $false))
    # ③ 不是 CA
    [void]$req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $false))
    # ④ SubjectKeyIdentifier
    [void]$req.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509SubjectKeyIdentifierExtension]::new($req.PublicKey, $false))

    $cert = $req.CreateSelfSigned([DateTimeOffset]::Now.AddDays(-1), [DateTimeOffset]::Now.AddYears(5))
    Write-Step "已生成：$($cert.Thumbprint)  到期=$($cert.NotAfter.ToString('yyyy-MM-dd'))"

    if (-not $WhatIfOnly) {
        New-Item -ItemType Directory -Force $storeDir | Out-Null
        [System.IO.File]::WriteAllBytes(
            $pfxPath,
            $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $pfxPassword))
        Write-Step "私钥已保存：$pfxPath"
    }
}

$certOnly = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new([byte[]]$cert.Export('Cert'))
New-Item -ItemType Directory -Force $storeDir | Out-Null
[System.IO.File]::WriteAllBytes($cerPath, $certOnly.Export('Cert'))
Write-Step "公钥证书：$cerPath"

Write-Head '② 把证书装进三个存储（My / TrustedPublisher / Root）'
if ($WhatIfOnly) {
    Write-Step '-WhatIfOnly：跳过装载'
} else {
    foreach ($store in 'My', 'TrustedPublisher') {
        Install-UserStore $store $cerPath
        Write-Step "$store ：已就位"
    }
    if ($SkipRoot) {
        Write-Step 'Root：按 -SkipRoot 跳过（签名会变成「链不受信」）'
    } else {
        $n = Install-UserRoot $cerPath
        Write-Step "Root ：已就位（自动确认了 $n 次系统的「安全警告」）"
    }
}

if ($ExportCer -ne '') {
    Write-Head '③ 导出公钥证书（给别的机器用）'
    $out = if ([IO.Path]::IsPathRooted($ExportCer)) { $ExportCer } else { Join-Path $repo $ExportCer }
    New-Item -ItemType Directory -Force (Split-Path -Parent $out) | Out-Null
    [System.IO.File]::WriteAllBytes($out, $certOnly.Export('Cert'))
    Write-Step "已导出：$out"
}

Write-Head "④ 签名 $Exe"
if ($WhatIfOnly) {
    Write-Step '-WhatIfOnly：跳过签名'
} else {
    $before = Get-AuthenticodeSignature $Exe
    Write-Step "签前：$($before.Status)"
    # 时间戳需要外网（本机网络受限，缺省不连）。没有时间戳不影响「本机信任这个发布者」，
    # 只影响「证书过期之后那次签名是否仍然成立」。
    [void](Set-AuthenticodeSignature -FilePath $Exe -Certificate $cert -HashAlgorithm SHA256)
}

Write-Head '⑤ 验收'
$final = Get-AuthenticodeSignature $Exe
Write-Step "文件：$Exe"
Write-Step "状态：$($final.Status)"
if ($final.SignerCertificate) {
    Write-Step "发布者：$(($final.SignerCertificate.Subject -split ',')[0] -replace '^CN=', '')"
    Write-Step "指纹：  $($final.SignerCertificate.Thumbprint)"
    $tp = Get-ChildItem Cert:\CurrentUser\TrustedPublisher -ErrorAction SilentlyContinue |
        Where-Object { $_.Thumbprint -eq $final.SignerCertificate.Thumbprint }
    $rt = Get-ChildItem Cert:\CurrentUser\Root -ErrorAction SilentlyContinue |
        Where-Object { $_.Thumbprint -eq $final.SignerCertificate.Thumbprint }
    Write-Step ("TrustedPublisher：{0}" -f $(if ($tp) { '在 ✓' } else { '不在 ✗' }))
    Write-Step ("Root：          {0}" -f $(if ($rt) { '在 ✓' } else { '不在 ✗' }))
    if ($final.Status -ne 'Valid') {
        Write-Warning "状态不是 Valid —— 先看上面两条存储是否都在（Root 不在 = 链不受信）"
    }
} else {
    Write-Warning '文件仍然没有签名'
}
Write-Host ''
Write-Host '限制（如实）：自签名证书只对「装过它」的机器生效。别的机器上装：' -ForegroundColor Yellow
Write-Host "  Import-Certificate -FilePath `"<导出的 .cer>`" -CertStoreLocation Cert:\CurrentUser\TrustedPublisher" -ForegroundColor Yellow
Write-Host "  Import-Certificate -FilePath `"<导出的 .cer>`" -CertStoreLocation Cert:\CurrentUser\Root" -ForegroundColor Yellow
Write-Host '要让任何人的机器都直接信任，只能买 OV/EV 代码签名证书（EV 可立即建立 SmartScreen 信誉）。' -ForegroundColor Yellow
