# NTFS 保存相关特性探针 —— research/NTFS-SAVE-FEATURES.md 里每一个数字都出自这里
#
# 用法：
#   pwsh -NoProfile -File research\ntfs-save-probe.ps1                 # 1 GiB，5 轮 A/B
#   pwsh -NoProfile -File research\ntfs-save-probe.ps1 -MiB 256 -Rounds 3
#   pwsh -NoProfile -File research\ntfs-save-probe.ps1 -Keep            # 留下临时文件
#
# 它**只写** -Dir（默认仓库内 .pdc-tmp\fsprobe\data，已被 .gitignore 忽略），跑完删干净。
# 不需要管理员；需要 ~3 GiB 空闲空间（1 GiB 基准文件 + 几份临时副本）。
param(
    [int]$MiB = 1024,
    [int]$Rounds = 5,
    [string]$Dir = '',
    [switch]$Keep
)

$ErrorActionPreference = 'Stop'
if (-not $Dir) {
    $root = Split-Path -Parent $PSScriptRoot
    $Dir = Join-Path $root '.pdc-tmp\fsprobe\data'
}
New-Item -ItemType Directory -Force -Path $Dir | Out-Null
# 每次跑用**自己的子目录**。理由：上一轮崩溃留下的同名文件会让"建硬链接"以 ERROR_ALREADY_EXISTS
# 失败，而失败的样子（长度和哈希都对不上）看起来像"硬链接不保内容"——我第一次就被它骗了一轮。
$Work = Join-Path $Dir ("ntfs-probe-" + $PID)
New-Item -ItemType Directory -Force -Path $Work | Out-Null

$cs = @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class NtfsProbe {
    public const uint GENERIC_READ  = 0x80000000;
    public const uint GENERIC_WRITE = 0x40000000;
    public const uint FILE_SHARE_ALL = 0x7;
    public const uint OPEN_EXISTING = 3;
    public const uint CREATE_ALWAYS = 2;
    public const uint ATTR_NORMAL = 0x80;
    public const uint FLAG_NO_BUFFERING  = 0x20000000;
    public const uint FLAG_WRITE_THROUGH = 0x80000000;

    public const uint FSCTL_SET_SPARSE             = 0x000900C4;
    public const uint FSCTL_SET_ZERO_DATA          = 0x000980C8;
    public const uint FSCTL_QUERY_ALLOCATED_RANGES = 0x000940CF;
    public const uint FSCTL_QUERY_FILE_REGIONS     = 0x00090284;
    public const uint FSCTL_DUPLICATE_EXTENTS      = 0x00098344;

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa,
        uint disposition, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool CreateHardLinkW(string newName, string existing, IntPtr sa);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool DeviceIoControl(SafeFileHandle h, uint code, byte[] inBuf, int inSize,
        byte[] outBuf, int outSize, out int returned, IntPtr ov);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool WriteFile(SafeFileHandle h, byte[] buf, int count, out int written, IntPtr ov);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool ReadFile(SafeFileHandle h, byte[] buf, int count, out int read, IntPtr ov);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool SetFilePointerEx(SafeFileHandle h, long distance, out long newPos, uint method);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool SetEndOfFile(SafeFileHandle h);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool FlushFileBuffers(SafeFileHandle h);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool GetVolumeInformationW(string root, StringBuilder vol, int volSize,
        out uint serial, out uint maxComp, out uint flags, StringBuilder fs, int fsSize);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool ReplaceFileW(string replaced, string replacement, string backup,
        uint flags, IntPtr excl, IntPtr reserved);

    // ── 卷 ────────────────────────────────────────────────────────────
    public static uint VolumeFlags(string root) {
        var sb = new StringBuilder(256); uint serial, maxComp, flags;
        if (!GetVolumeInformationW(root, null, 0, out serial, out maxComp, out flags, sb, 256)) return 0;
        return flags;
    }

    // ── 打开 ──────────────────────────────────────────────────────────
    public static SafeFileHandle OpenRead(string p) {
        return CreateFileW(p, GENERIC_READ, FILE_SHARE_ALL, IntPtr.Zero, OPEN_EXISTING, ATTR_NORMAL, IntPtr.Zero);
    }
    public static SafeFileHandle OpenRW(string p, bool create) {
        return CreateFileW(p, GENERIC_WRITE | GENERIC_READ, FILE_SHARE_ALL, IntPtr.Zero,
            create ? CREATE_ALWAYS : OPEN_EXISTING, ATTR_NORMAL, IntPtr.Zero);
    }
    public static SafeFileHandle OpenNoBuffering(string p) {
        return CreateFileW(p, GENERIC_WRITE | GENERIC_READ, FILE_SHARE_ALL, IntPtr.Zero,
            CREATE_ALWAYS, ATTR_NORMAL | FLAG_NO_BUFFERING, IntPtr.Zero);
    }

    public static byte[] Pattern(int n) {
        var b = new byte[n]; uint x = 12345;
        for (int i = 0; i < n; i++) { x = x * 1664525 + 1013904223; b[i] = (byte)(x >> 24); }
        return b;
    }

    // ── 顺序写 / 读 ───────────────────────────────────────────────────
    public static double SeqWrite(string path, long total, int chunk, bool flush) {
        var h = OpenRW(path, true);
        if (h.IsInvalid) return -Marshal.GetLastWin32Error();
        var buf = Pattern(chunk); int w; long done = 0;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        while (done < total) {
            if (!WriteFile(h, buf, chunk, out w, IntPtr.Zero)) { var e = Marshal.GetLastWin32Error(); h.Dispose(); return -e; }
            done += w;
        }
        if (flush) FlushFileBuffers(h);
        sw.Stop(); h.Dispose(); return sw.Elapsed.TotalSeconds;
    }

    // ── 块克隆 ────────────────────────────────────────────────────────
    public static int CloneRange(SafeFileHandle src, SafeFileHandle dst, long srcOff, long dstOff, long len) {
        var buf = new byte[32];
        BitConverter.GetBytes(src.DangerousGetHandle().ToInt64()).CopyTo(buf, 0);
        BitConverter.GetBytes(srcOff).CopyTo(buf, 8);
        BitConverter.GetBytes(dstOff).CopyTo(buf, 16);
        BitConverter.GetBytes(len).CopyTo(buf, 24);
        int ret;
        if (DeviceIoControl(dst, FSCTL_DUPLICATE_EXTENTS, buf, 32, null, 0, out ret, IntPtr.Zero)) return 0;
        return Marshal.GetLastWin32Error();
    }

    // ── 稀疏 / 清零 / 区间 ────────────────────────────────────────────
    public static int SetSparse(SafeFileHandle h) {
        int ret;
        if (DeviceIoControl(h, FSCTL_SET_SPARSE, null, 0, null, 0, out ret, IntPtr.Zero)) return 0;
        return Marshal.GetLastWin32Error();
    }
    public static int ZeroData(SafeFileHandle h, long off, long beyond) {
        var buf = new byte[16];
        BitConverter.GetBytes(off).CopyTo(buf, 0);
        BitConverter.GetBytes(beyond).CopyTo(buf, 8);
        int ret;
        if (DeviceIoControl(h, FSCTL_SET_ZERO_DATA, buf, 16, null, 0, out ret, IntPtr.Zero)) return 0;
        return Marshal.GetLastWin32Error();
    }
    public static string AllocatedRanges(SafeFileHandle h, long fileLen) {
        var inBuf = new byte[16]; var outBuf = new byte[16 * 8]; int ret;
        BitConverter.GetBytes(0L).CopyTo(inBuf, 0);
        BitConverter.GetBytes(fileLen).CopyTo(inBuf, 8);
        if (!DeviceIoControl(h, FSCTL_QUERY_ALLOCATED_RANGES, inBuf, 16, outBuf, outBuf.Length, out ret, IntPtr.Zero))
            return "err=" + Marshal.GetLastWin32Error();
        int n = Math.Min(ret / 16, 8); var sb = new StringBuilder();
        for (int i = 0; i < n; i++)
            sb.AppendFormat("[{0}+{1}] ", BitConverter.ToInt64(outBuf, i * 16), BitConverter.ToInt64(outBuf, i * 16 + 8));
        return n == 0 ? "(none)" : sb.ToString();
    }
    public static string QueryFileRegions(SafeFileHandle h, long fileLen) {
        var inBuf = new byte[24]; var outBuf = new byte[16 + 24 * 8]; int ret;
        BitConverter.GetBytes(0L).CopyTo(inBuf, 0);
        BitConverter.GetBytes(fileLen).CopyTo(inBuf, 8);
        BitConverter.GetBytes(1u).CopyTo(inBuf, 16);       // FILE_REGION_USAGE_VALID_CACHED_DATA
        if (!DeviceIoControl(h, FSCTL_QUERY_FILE_REGIONS, inBuf, 24, outBuf, outBuf.Length, out ret, IntPtr.Zero))
            return "err=" + Marshal.GetLastWin32Error();
        uint total = BitConverter.ToUInt32(outBuf, 4), count = BitConverter.ToUInt32(outBuf, 8);
        var sb = new StringBuilder(string.Format("total={0} count={1} ", total, count));
        for (int i = 0; i < Math.Min((int)count, 3); i++)
            sb.AppendFormat("[{0}+{1} usage=0x{2:X}] ",
                BitConverter.ToInt64(outBuf, 16 + i * 24),
                BitConverter.ToInt64(outBuf, 24 + i * 24),
                BitConverter.ToUInt32(outBuf, 32 + i * 24));
        return sb.ToString();
    }

    // ── 读 + 写（wflags 决定写侧是否 NO_BUFFERING）────────────────────
    public static double CopyRange(string src, string dst, long total, int chunk, uint wflags) {
        var s = OpenRead(src);
        var d = CreateFileW(dst, GENERIC_WRITE | GENERIC_READ, FILE_SHARE_ALL, IntPtr.Zero, CREATE_ALWAYS,
            ATTR_NORMAL | wflags, IntPtr.Zero);
        if (s.IsInvalid || d.IsInvalid) { s.Dispose(); d.Dispose(); return -Marshal.GetLastWin32Error(); }
        var b = new byte[chunk]; int r, w; long done = 0;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        while (done < total) {
            if (!ReadFile(s, b, chunk, out r, IntPtr.Zero)) { s.Dispose(); d.Dispose(); return -Marshal.GetLastWin32Error(); }
            if (r == 0) break;
            if (!WriteFile(d, b, r, out w, IntPtr.Zero)) { s.Dispose(); d.Dispose(); return -Marshal.GetLastWin32Error(); }
            done += w;
        }
        FlushFileBuffers(d);
        sw.Stop(); s.Dispose(); d.Dispose(); return sw.Elapsed.TotalSeconds;
    }
    public static double CopyRangeAt(SafeFileHandle src, long srcOff, SafeFileHandle dst, long dstOff, long len, int chunk) {
        var b = new byte[chunk]; long p = 0; int r, w; long dummy;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        while (p < len) {
            int n = (int)Math.Min(chunk, len - p);
            SetFilePointerEx(src, srcOff + p, out dummy, 0);
            if (!ReadFile(src, b, n, out r, IntPtr.Zero)) return -Marshal.GetLastWin32Error();
            SetFilePointerEx(dst, dstOff + p, out dummy, 0);
            if (!WriteFile(dst, b, r, out w, IntPtr.Zero)) return -Marshal.GetLastWin32Error();
            p += r;
        }
        sw.Stop(); return sw.Elapsed.TotalSeconds;
    }

    // ── 原位动作 ──────────────────────────────────────────────────────
    public static double Append(string path, long oldLen, byte[] delta) {
        var h = OpenRW(path, false); long dummy; int w;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        SetFilePointerEx(h, oldLen, out dummy, 0);
        if (!WriteFile(h, delta, delta.Length, out w, IntPtr.Zero)) { h.Dispose(); return -Marshal.GetLastWin32Error(); }
        FlushFileBuffers(h);
        sw.Stop(); h.Dispose(); return sw.Elapsed.TotalSeconds;
    }
    public static double Truncate(string path, long newLen) {
        var h = OpenRW(path, false); long dummy;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        SetFilePointerEx(h, newLen, out dummy, 0);
        SetEndOfFile(h);
        FlushFileBuffers(h);
        sw.Stop(); h.Dispose(); return sw.Elapsed.TotalSeconds;
    }
    public static double ShiftTail(SafeFileHandle h, long from, long len, long delta, int chunk) {
        var b = new byte[chunk]; int r, w; long dummy;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        if (delta > 0) {
            long p = len;
            while (p > 0) {
                int n = (int)Math.Min(chunk, p); p -= n;
                SetFilePointerEx(h, from + p, out dummy, 0);
                if (!ReadFile(h, b, n, out r, IntPtr.Zero)) return -Marshal.GetLastWin32Error();
                SetFilePointerEx(h, from + p + delta, out dummy, 0);
                if (!WriteFile(h, b, r, out w, IntPtr.Zero)) return -Marshal.GetLastWin32Error();
            }
        }
        sw.Stop(); return sw.Elapsed.TotalSeconds;
    }
    public static bool WriteAt(SafeFileHandle h, long off, byte[] bytes) {
        long dummy; int w;
        if (!SetFilePointerEx(h, off, out dummy, 0)) return false;
        return WriteFile(h, bytes, bytes.Length, out w, IntPtr.Zero);
    }
    // NO_BUFFERING 句柄上写一个非 4 KiB 对齐的尾巴 → 期望失败（87）
    public static int UnalignedTailNoBuffering(string path, int aligned, int tail) {
        var h = OpenNoBuffering(path); int w;
        if (!WriteFile(h, Pattern(aligned), aligned, out w, IntPtr.Zero)) { var e = Marshal.GetLastWin32Error(); h.Dispose(); return e; }
        if (!WriteFile(h, Pattern(tail), tail, out w, IntPtr.Zero)) { var e = Marshal.GetLastWin32Error(); h.Dispose(); return -e; }
        h.Dispose(); return 0;
    }
    public static double FlushMillis(string path) {
        var h = OpenRW(path, false);
        var sw = System.Diagnostics.Stopwatch.StartNew();
        FlushFileBuffers(h);
        sw.Stop(); h.Dispose(); return sw.Elapsed.TotalMilliseconds;
    }
    public static int ReplaceFile(string target, string replacement) {
        if (ReplaceFileW(target, replacement, null, 1, IntPtr.Zero, IntPtr.Zero)) return 0;
        return Marshal.GetLastWin32Error();
    }
}
'@
Add-Type -TypeDefinition $cs -Language CSharp

function Show($name, $value) { Write-Output ("  {0,-46} {1}" -f $name, $value) }
function Stat($arr) {
    $s = @($arr | Sort-Object)
    "{0:N3} / {1:N3} / {2:N3} s" -f $s[0], $s[[int](($s.Count - 1) / 2)], $s[-1]
}
function P($n) { Join-Path $Work $n }
# 用 .NET 直接算哈希（少一个 cmdlet 依赖）。
# **踩过的坑**：变量名不能与 `param()` 里的 `[switch]` 同名 —— PowerShell 大小写不敏感，
# 于是 `$keep = ...` 实际是在给 `[switch]$Keep` 赋值，报的错是"无法把 String 转成
# SwitchParameter"，与哈希本身毫无关系。第一次排查时我错怪了 Get-FileHash。
function HashOf($path) {
    $bytes = [System.IO.File]::ReadAllBytes($path)
    [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($bytes))
}

$MB = 1MB
$CHUNK = 4MB
$total = [int64]$MiB * $MB
$root = [System.IO.Path]::GetPathRoot($Dir)
Write-Output "probe dir : $Work"
Write-Output "volume    : $root   file: $MiB MiB"
Write-Output ''

# ── 0 ────────────────────────────────────────────────────────────────────
Write-Output '=== 0. volume capability bits ==='
$flags = [NtfsProbe]::VolumeFlags($root)
Show 'GetVolumeInformationW flags' ("0x{0:X8}" -f $flags)
$bits = [ordered]@{
    'FILE_SUPPORTS_SPARSE_FILES'        = 0x00000040
    'FILE_NAMED_STREAMS (ADS)'          = 0x00040000
    'FILE_SUPPORTS_HARD_LINKS'          = 0x00400000
    'FILE_SUPPORTS_USN_JOURNAL'         = 0x02000000
    'FILE_SUPPORTS_INTEGRITY_STREAMS'   = 0x04000000   # ReFS
    'FILE_SUPPORTS_BLOCK_REFCOUNTING'   = 0x08000000   # 块克隆
    'FILE_SUPPORTS_SPARSE_VDL'          = 0x10000000
}
foreach ($k in $bits.Keys) { Show $k (($flags -band $bits[$k]) -ne 0) }

# ── 1 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 1. block cloning (FSCTL_DUPLICATE_EXTENTS_TO_FILE) ==='
$src = P 'clone-src.bin'; $dst = P 'clone-dst.bin'
[void][NtfsProbe]::SeqWrite($src, 64 * $MB, $CHUNK, $true)
$s = [NtfsProbe]::OpenRead($src); $d = [NtfsProbe]::OpenRW($dst, $true)
Show 'clone 64 MiB @0 -> err' ([NtfsProbe]::CloneRange($s, $d, 0, 0, 64 * $MB))
Show 'clone 4 MiB @dst+1 (unaligned) -> err' ([NtfsProbe]::CloneRange($s, $d, 0, 1, 4 * $MB))
$d.Dispose(); $s.Dispose()
Show 'destination length' ((Get-Item $dst).Length)
Show '(1 = ERROR_INVALID_FUNCTION = 该 FSCTL 未实现)' ''

# ── 2 ────────────────────────────────────────────────────────────────────
Write-Output '=== 2. sparse + FSCTL_SET_ZERO_DATA + 区间查询 ==='
$sp = P 'sparse.bin'
[void][NtfsProbe]::SeqWrite($sp, 16 * $MB, $CHUNK, $true)
$h = [NtfsProbe]::OpenRW($sp, $false)
Show 'allocated before' ([NtfsProbe]::AllocatedRanges($h, 16 * $MB))
Show 'FSCTL_SET_SPARSE err' ([NtfsProbe]::SetSparse($h))
Show 'FSCTL_SET_ZERO_DATA [4M,8M) err' ([NtfsProbe]::ZeroData($h, 4 * $MB, 8 * $MB))
Show 'allocated after (稀疏：块真的释放)' ([NtfsProbe]::AllocatedRanges($h, 16 * $MB))
Show 'FSCTL_QUERY_FILE_REGIONS (VDL)' ([NtfsProbe]::QueryFileRegions($h, 16 * $MB))
$h.Dispose()
$nz = P 'nonzero.bin'
[void][NtfsProbe]::SeqWrite($nz, 16 * $MB, $CHUNK, $true)
$h = [NtfsProbe]::OpenRW($nz, $false)
Show 'non-sparse: SET_ZERO_DATA err' ([NtfsProbe]::ZeroData($h, 4 * $MB, 8 * $MB))
Show 'non-sparse: allocated after (不释放)' ([NtfsProbe]::AllocatedRanges($h, 16 * $MB))
$h.Dispose()

# ── 3 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output "=== 3. rewrite 的写侧：缓冲 vs NO_BUFFERING（$Rounds 轮交替）==="
$main = P 'main.bin'
[void][NtfsProbe]::SeqWrite($main, $total, $CHUNK, $true)
$tmpBuf = P 'ab-buffered.tmp'; $tmpNb = P 'ab-nobuf.tmp'
$bufT = @(); $nbT = @()
for ($i = 0; $i -lt $Rounds; $i++) {
    $bufT += [NtfsProbe]::CopyRange($main, $tmpBuf, $total, $CHUNK, 0)
    $nbT += [NtfsProbe]::CopyRange($main, $tmpNb, $total, $CHUNK, 0x20000000)
}
Show 'buffered      min/median/max' (Stat $bufT)
Show 'NO_BUFFERING  min/median/max' (Stat $nbT)
Show 'buffered      runs' (($bufT | ForEach-Object { '{0:N3}' -f $_ }) -join ' ')
Show 'NO_BUFFERING  runs' (($nbT | ForEach-Object { '{0:N3}' -f $_ }) -join ' ')
Remove-Item $tmpBuf, $tmpNb -Force -ErrorAction SilentlyContinue

# ── 4 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 4. 尾部原位：追加 / 截断 / 平移（对照 Rewrite 的 O(n)）==='
Show ("append 1 MiB   : {0:N4} s" -f ([NtfsProbe]::Append($main, $total, [NtfsProbe]::Pattern(1MB))))
Show ("append 1 byte  : {0:N4} s" -f ([NtfsProbe]::Append($main, $total + 1MB, [byte[]](0x41))))
Show ("truncate 尾 1K : {0:N4} s" -f ([NtfsProbe]::Truncate($main, $total + 1MB - 1KB)))
# 原位尾部平移（不原子，仅作对照）
$shift = P 'shift.bin'
Copy-Item $main $shift -Force
$h = [NtfsProbe]::OpenRW($shift, $false)
[void][NtfsProbe]::FlushFileBuffers($h)          # 先把拷贝留下的脏页刷掉，不计入
foreach ($tailMiB in @(1, [int]($MiB / 2))) {
    $from = $total - ([int64]$tailMiB * $MB)
    $t = [NtfsProbe]::ShiftTail($h, $from, $total - $from, 1, $CHUNK)
    [void][NtfsProbe]::FlushFileBuffers($h)
    Show ("in-place shift tail={0,4} MiB : {1:N4} s" -f $tailMiB, $t)
}
$h.Dispose()

# ── 5 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 5. VDL 空洞陷阱：往新文件的高位只写尾部 ==='
foreach ($sparseFirst in @($false, $true)) {
    $g = P ('gap-' + $(if ($sparseFirst) { 'sparse' } else { 'plain' }) + '.bin')
    $s = [NtfsProbe]::OpenRead($main)
    $d = [NtfsProbe]::OpenRW($g, $true)
    $es = -1; if ($sparseFirst) { $es = [NtfsProbe]::SetSparse($d) }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    [void][NtfsProbe]::CopyRangeAt($s, $total - $MB, $d, $total - $MB, $MB, $CHUNK)
    [void][NtfsProbe]::FlushFileBuffers($d)
    $sw.Stop()
    $alloc = [NtfsProbe]::AllocatedRanges($d, $total)
    $d.Dispose(); $s.Dispose()
    Show ("只写最后 1 MiB (sparse={0})" -f $sparseFirst) ("{0:N3} s   set_sparse_err={1}   alloc={2}" -f $sw.Elapsed.TotalSeconds, $es, $alloc)
}

# ── 6 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 6. 计时口径：FlushFileBuffers 刷的是整个文件的脏页 ==='
$copy = P 'flushcopy.bin'
Show '刚写好的 main.bin flush' ("{0:N1} ms" -f [NtfsProbe]::FlushMillis($main))
Copy-Item $main $copy -Force
Show ("刚复制完的 {0} MiB flush（脏页）" -f $MiB) ("{0:N1} ms" -f [NtfsProbe]::FlushMillis($copy))
Show '同一文件再 flush（已干净）' ("{0:N1} ms" -f [NtfsProbe]::FlushMillis($copy))

# ── 7 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 7. NO_BUFFERING 的对齐约束 ==='
$u = P 'unaligned.bin'
Show 'write 4 MiB then 100 B (NO_BUFFERING)' ([NtfsProbe]::UnalignedTailNoBuffering($u, 4 * $MB, 100))
Show '(87 = ERROR_INVALID_PARAMETER：尾部零头必须回退缓冲写)' ''

# ── 8 ────────────────────────────────────────────────────────────────────
Write-Output '=== 8. ADS 当侧车：ReplaceFileW 之后谁活着 ==='
$t1 = P 'ads-target.bin'; $t2 = P 'ads-repl.bin'
[void][NtfsProbe]::SeqWrite($t1, 1 * $MB, $CHUNK, $true)
[void][NtfsProbe]::SeqWrite($t2, 1 * $MB, $CHUNK, $true)
Set-Content -Path $t1 -Stream 'pdlines' -Value 'OLD-INDEX' -NoNewline
Set-Content -Path $t2 -Stream 'pdlines' -Value 'NEW-INDEX' -NoNewline
Show 'ReplaceFileW err' ([NtfsProbe]::ReplaceFile($t1, $t2))
Show 'target :pdlines after replace' ("'{0}'" -f (Get-Content -Path $t1 -Stream 'pdlines' -ErrorAction SilentlyContinue))

# ── 9 ────────────────────────────────────────────────────────────────────
Write-Output ''
Write-Output '=== 9. 硬链接 = O(1) 快照 ==='
$hl = P 'hl-orig.bin'; $hl2 = P 'hl-snapshot.bin'; $hlNew = P 'hl-new.tmp'
Remove-Item $hl, $hl2, $hlNew -Force -ErrorAction SilentlyContinue

[void][NtfsProbe]::SeqWrite($hl, 64 * $MB, $CHUNK, $true)
$hashBefore = HashOf $hl      # 不能叫 $keep：与 [switch]$Keep 是同一个变量
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$ok = [NtfsProbe]::CreateHardLinkW($hl2, $hl, [IntPtr]::Zero)
$sw.Stop()
Show 'CreateHardLinkW(64 MiB) ok / ms' ("{0} / {1:N2} ms (err={2})" -f $ok, $sw.Elapsed.TotalMilliseconds, $(if ($ok) { 0 } else { [System.Runtime.InteropServices.Marshal]::GetLastWin32Error() }))
[void][NtfsProbe]::SeqWrite($hlNew, 64 * $MB, $CHUNK, $true)
[void][NtfsProbe]::Truncate($hlNew, 32 * $MB)
Show 'ReplaceFileW over original err' ([NtfsProbe]::ReplaceFile($hl, $hlNew))
Show 'snapshot length' ((Get-Item $hl2).Length)
Show 'snapshot SHA256 == original SHA256' ((HashOf $hl2) -eq $hashBefore)
Show 'new file length' ((Get-Item $hl).Length)

# ── 清理 ────────────────────────────────────────────────────────────────
Write-Output ''
if (-not $Keep) {
    # 只删本次自己的子目录，且先确认它确实在 -Dir 之下（不做任何"按计算路径递归删除"的事）
    $full = [System.IO.Path]::GetFullPath($Work)
    $base = [System.IO.Path]::GetFullPath($Dir)
    if ($full.StartsWith($base, [System.StringComparison]::OrdinalIgnoreCase) -and $full.Length -gt $base.Length) {
        Remove-Item $full -Recurse -Force -ErrorAction SilentlyContinue
        Write-Output "临时文件已删除：$full（-Keep 可保留）"
    } else {
        Write-Output "拒绝删除不在 -Dir 之下的路径：$full"
    }
} else {
    Write-Output "临时文件保留在 $Work"
}
