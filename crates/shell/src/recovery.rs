//! **崩溃不丢数据**：退出时把未保存内容写进备份，下次打开同名文件时提示恢复
//! （NFR-2.1 / P6）。
//!
//! # 需求原文与这里做到哪一步
//!
//! > NFR-2.1 崩溃不丢数据：退出时备份未保存内容。
//!
//! 本模块交付的是**完整的一半**（另一半在 `startup` 里接）：
//!
//! | 环节 | 本阶段做到 |
//! |---|---|
//! | 写备份 | ✅ 关窗时若有未保存改动，**即使选择「不保存退出」**也先写一份备份 |
//! | 发现备份 | ✅ 打开一个文件时查一次「这个文件有没有对应的备份」 |
//! | 提示 | ✅ 状态栏 + 正文区顶部提示「发现上次未保存的备份」 |
//! | 恢复动作 | ⚠️ **只做到「打开备份文件」**（提示里给完整路径，`Ctrl+Shift+S` 另存回原位是用户的一步操作） |
//!
//! 「恢复动作只做打开」是需求明确允许的简化（「恢复动作可以只做『打开备份文件』」）。
//!
//! # 备份写在哪，以及为什么不写在文件旁边
//!
//! | 候选 | 问题 |
//! |---|---|
//! | 目标文件同目录的 `.pdc-tmp/` | 只在**目标可写**时才成立。而「未保存」的常见原因恰恰是**目标不可写**（只读文件、只读目录、卷满、UAC 保护目录）—— 备份会在最需要它的时候失败 |
//! | **`%LOCALAPPDATA%\ProjectDocs\backup\`**（本模块选的） | 需要**一次**环境变量查询（关窗路径上，不在启动路径上）；跨卷（某些情形下 `MoveFileExW` 会退化，但这里只是普通 `write`） |
//! | `%TEMP%` | 系统「磁盘清理」会删它，而恢复文件的价值恰恰是**跨天**的 |
//!
//! 选 `%LOCALAPPDATA%`（回退顺序：`%LOCALAPPDATA%` → `%APPDATA%` → `%TEMP%` → 仓库内
//! `.pdc-tmp/`）：
//!
//! - 它是**每用户**的，不需要管理员权限；
//! - 系统的临时文件清理不会碰 `LocalAppData` 下的应用目录；
//! - 它不在用户的工程目录里，不会污染 Git（`.gitignore` 也不必为它加规则）。
//!
//! # 文件名里为什么必须有「原文件名 + 时间戳」（需求原文点名要）
//!
//! ```text
//! <原文件名>.<稳定哈希>.<yyyymmdd-hhmmss>.<pid>.pdcbak
//!  report.txt   a1b2c3d4   20261124-153012     1234
//! ```
//!
//! - **原文件名**：人去 `%LOCALAPPDATA%\ProjectDocs\backup\` 里翻的时候能认出它是谁的；
//! - **稳定哈希**（原文件**完整路径**的 FNV-1a）：同名不同目录的两个 `report.txt`
//!   必须对应两份备份。用完整路径的哈希而不是路径本身，是因为路径里的 `\` 与 `:`
//!   在文件名里非法（而转义又会让「原文件名」那一截失去可读性）；
//! - **时间戳**：同一个文件可以有**多份**未保存备份（崩溃一次、再崩溃一次）。
//!   需求原文要求文件名含时间戳，恢复提示里也要显示它；
//! - **pid**：两次崩溃落在同一秒时仍然不会互相覆盖（极其罕见，但覆盖的代价是丢数据）。
//!
//! # 备份什么时候清理（需求要求「写进文档」）
//!
//! 三条规则，**没有一条是「到期自动删」**（那会在用户出差回来时把唯一的一份删掉）：
//!
//! 1. **保存成功之后**：同一原文件的所有备份都删掉（内容已经落盘，备份没有价值了）。
//!    [`discard_for`] 由 `app::poll_save` 在保存成功后调用。
//! 2. **备份写出成功之后**：同一个原文件**更早的**备份删掉，只留最新的那一份 ——
//!    否则「改一次、崩溃一次」会攒出几十份内容几乎相同的文件。
//! 3. **手动**：用户可以自己删那个目录（文件扩展名是 `.pdcbak`，一眼可辨）。
//!
//! 另外，[`find_for`] 只认**最近 [`STALE_DAYS`] 天**的备份：更早的不再提示（但仍留在
//! 磁盘上等用户处置）—— 一条「三个月前的备份」的提示只会训练用户无脑点掉它。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 备份文件的扩展名（`report.txt.<hash>.<时间>.<pid>.pdcbak`）。
pub const BACKUP_EXT: &str = "pdcbak";

/// 超过这么多天的备份**不再提示**（文件仍留在磁盘上）。
pub const STALE_DAYS: u64 = 30;

/// 设置项 `backup_keep_days` 的当前值（启动时装一次；改设置立即生效）。
///
/// # 为什么是进程级而不是参数
///
/// [`find_for`] 在**首帧提交之后**被调用一次（提示「发现可恢复的备份」），它拿不到
/// `WindowRun`；而每查一次读一遍 `settings.txt` 会把一次目录列举变成 IO ×2。
static STALE_DAYS_SETTING: AtomicU64 = AtomicU64::new(STALE_DAYS);

/// 当前保留天数（夹在 1–365）。
pub fn stale_days() -> u64 {
    STALE_DAYS_SETTING.load(Ordering::Relaxed).clamp(1, 365)
}

/// 装当前保留天数。
pub fn set_stale_days(days: u64) {
    STALE_DAYS_SETTING.store(days.clamp(1, 365), Ordering::Relaxed);
}

/// 一个备份「太老、不再提示」的纯判据（`age_days > days`）。
pub fn is_stale(age_days: i64, days: u64) -> bool {
    age_days > days.clamp(1, 365) as i64
}

/// 原文件名最多占多少个字符（文件名总长要受 260 字符的经典上限约束）。
const MAX_STEM_CHARS: usize = 60;

// ── 目录 ──────────────────────────────────────────────────────────────────

/// 备份目录：`%LOCALAPPDATA%\ProjectDocs\backup\`（取不到时逐级回退）。
///
/// 回退链与理由见模块文档。**不在启动路径上**：只有「关窗要写备份」与「打开文件后
/// 要查备份」两处调它，而后者在 `run_window` 的末尾（首帧提交之后）。
pub fn backup_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = crate::test_support::directory("recovery.backup") {
        return dir;
    }
    for key in ["LOCALAPPDATA", "APPDATA", "TEMP"] {
        if let Ok(base) = std::env::var(key) {
            if !base.is_empty() {
                let p = Path::new(&base).join("ProjectDocs").join("backup");
                if ensure_dir(&p) {
                    return p;
                }
            }
        }
    }
    // 最后兜底：仓库内 `.pdc-tmp/backup/`（测试环境、以及上面三处都不可写时）。
    let p = projectdocs_testutil::workspace_root()
        .join(".pdc-tmp")
        .join("backup");
    let _ = ensure_dir(&p);
    p
}

/// 确保目录存在；成功返回 `true`。
fn ensure_dir(p: &Path) -> bool {
    std::fs::create_dir_all(p).is_ok()
}

// ── 备份文件名的构造与解析 ────────────────────────────────────────────────

/// 一份备份的「身份」：从文件名里解出来的三段（原文件名 / 时间戳 / 哈希）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupName {
    /// 原文件名（不含目录）。
    pub origin_name: String,
    /// 时间戳原文（`20261124-153012`）。
    pub stamp: String,
    /// 原文件完整路径的稳定哈希（8 位十六进制）。
    pub hash: String,
}

impl BackupName {
    /// 时间戳的人读形式：`2026-11-24 15:30:12`。
    ///
    /// 解析失败时原样返回 —— 一份格式奇怪的备份**仍然要能被提示出来**，
    /// 因为它的内容可能正是用户唯一的一份。
    pub fn human_time(&self) -> String {
        let s = &self.stamp;
        if s.len() != 15 {
            return s.clone();
        }
        let b = s.as_bytes();
        if b[8] != b'-' {
            return s.clone();
        }
        format!(
            "{}-{}-{} {}:{}:{}",
            &s[0..4],
            &s[4..6],
            &s[6..8],
            &s[9..11],
            &s[11..13],
            &s[13..15]
        )
    }
}

/// 原文件完整路径的**稳定哈希**（FNV-1a 64，取 8 位十六进制）。
///
/// # 为什么不用 `std::collections::hash_map::DefaultHasher`
///
/// 它的输出**不保证跨 Rust 版本稳定**（实现可以换）。而备份文件名里带着这个哈希，
/// 换一次工具链就让所有旧备份认不出来 —— 那正是「恢复」最不该失效的时刻。
/// FNV-1a 十行写完、到处一样、不用引依赖。
pub fn path_hash(path: &Path) -> String {
    let s = path.to_string_lossy();
    // Windows 路径大小写不敏感：统一成小写，免得 `C:\A.txt` 与 `c:\a.txt`
    // 生成两份互相看不见的备份。
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // 小写化在哈希之后再对「大小写不同的同一路径」不生效，所以先统一：
    // 上面已经按原始字节算了一次；这里对 ASCII 大小写做一次补偿太绕，
    // 直接重算一遍（路径长度 < 260，两遍的成本可以忽略）。
    let _ = h;
    let lower = s.to_ascii_lowercase();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in lower.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", (h ^ (h >> 32)) as u32)
}

/// 时间戳（`20261124-153012`）由调用方给（测试要对它做确定性断言）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// 年。
    pub year: i32,
    /// 月（1–12）。
    pub month: u32,
    /// 日（1–31）。
    pub day: u32,
    /// 时。
    pub hour: u32,
    /// 分。
    pub minute: u32,
    /// 秒。
    pub second: u32,
}

impl Stamp {
    /// `20261124-153012`。
    pub fn text(&self) -> String {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// 现在（本地时间）。
    ///
    /// 用 `GetLocalTime` 而不是 `SystemTime` + 自己算时区：后者要处理运行期时区变更
    /// 与夏令时，而备份文件名里的时间只需要「和用户手表上的一致」。
    #[cfg(windows)]
    pub fn now() -> Self {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime 无参数，写出参到栈上结构。
        let st = unsafe { GetLocalTime() };
        Self {
            year: i32::from(st.wYear),
            month: u32::from(st.wMonth),
            day: u32::from(st.wDay),
            hour: u32::from(st.wHour),
            minute: u32::from(st.wMinute),
            second: u32::from(st.wSecond),
        }
    }

    /// 非 Windows：从 `SystemTime` 的 UNIX 秒换算（UTC，不处理时区）。
    #[cfg(not(windows))]
    pub fn now() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0) as i64;
        Self::from_unix_utc(secs)
    }

    /// UNIX 秒 → 时间戳（UTC，非 Windows 用）。
    #[cfg(not(windows))]
    fn from_unix_utc(secs: i64) -> Self {
        // 只用最简单的 civil-from-days 算法，不引 datetime 依赖（NFR-4.1 的精神）。
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        Self {
            year: y,
            month: m,
            day: d,
            hour: (rem / 3600) as u32,
            minute: ((rem % 3600) / 60) as u32,
            second: (rem % 60) as u32,
        }
    }

    /// `yyyymmdd`（只给「是不是太旧了」的判据用）。
    pub fn day_number(&self) -> i64 {
        // 简化到「按 400 年周期的天数」：只用于排序与「超过 N 天」的粗略判断。
        let y = i64::from(self.year);
        let m = i64::from(self.month);
        let d = i64::from(self.day);
        let y2 = if m <= 2 { y - 1 } else { y };
        let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
        let yoe = y2 - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe
    }
}

/// 非 Windows 的 `civil_from_days`（Howard Hinnant 的算法，10 行内）。
#[cfg(not(windows))]
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

/// 备份文件名（不含目录）：`<stem>.<hash>.<stamp>.<pid>.pdcbak`。
///
/// `stem` 会被清洗成一个**合法**的 Windows 文件名（去掉 `<>:"/\|?*` 与控制字符，
/// 截到 [`MAX_STEM_CHARS`] 个字符）。清洗只影响**可读性**，不影响身份 ——
/// 身份由 `.hash` 那一段承担。
pub fn backup_file_name(origin: &Path, stamp: &Stamp, pid: u32) -> String {
    format!(
        "{}.{}.{}.{}.{}",
        sanitize_stem(origin),
        path_hash(origin),
        stamp.text(),
        pid,
        BACKUP_EXT
    )
}

/// 原文件名的可读形式（清洗过）。
fn sanitize_stem(origin: &Path) -> String {
    let raw = origin
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未命名".to_string());
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim();
    let mut out: String = trimmed.chars().take(MAX_STEM_CHARS).collect();
    if out.is_empty() {
        out.push_str("未命名");
    }
    out
}

/// 从备份文件名里解出三段身份；不是本模块的备份就返回 `None`。
pub fn parse_backup_name(name: &str) -> Option<BackupName> {
    let base = name.strip_suffix(&format!(".{BACKUP_EXT}"))?;
    // 从右往左切：`<stem>.<hash>.<stamp>.<pid>`。`stem` 自己可能含点，
    // 所以只能从尾部倒着认。
    let (rest, _pid) = base.rsplit_once('.')?;
    let (rest, stamp) = rest.rsplit_once('.')?;
    let (stem, hash) = rest.rsplit_once('.')?;
    // 时间戳与哈希的形状都必须是确定的，否则一个偶然叫 `a.b.c.d.pdcbak` 的文件
    // 会被误当成备份（然后被删掉）。
    if stamp.len() != 15 || stamp.as_bytes()[8] != b'-' || !stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return None;
    }
    if hash.len() != 8 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if stem.is_empty() {
        return None;
    }
    Some(BackupName {
        origin_name: stem.to_string(),
        stamp: stamp.to_string(),
        hash: hash.to_string(),
    })
}

// ── 写 / 找 / 删 ──────────────────────────────────────────────────────────

/// 一次成功的备份写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    /// 备份文件路径。
    pub path: PathBuf,
    /// 写了多少字节。
    pub bytes: u64,
    /// 时间戳。
    pub stamp: Stamp,
}

/// 把 `bytes` 写成 `origin` 的备份。返回备份路径。
///
/// # 为什么这里**不做**原子替换
///
/// 备份不是「用户的正式文件」，它只有一个读者（下次启动的我们）。最坏情形是「备份
/// 写坏了，下次发现它是空文件」—— 那时用户本来就还有原文件。为此多写一遍落盘
/// （`FlushFileBuffers`）会让**关窗**多等几百毫秒，而关窗是用户已经决定离开的时刻。
/// **唯一要保证的是不覆盖旧备份**（文件名带时间戳 + pid）。
///
/// # 为什么写完要清掉更早的备份
///
/// 见模块文档「备份什么时候清理」第 2 条。只清**同一个原文件**（同一 hash）的，
/// 绝不碰别人的。
#[allow(dead_code)] // 生产路径走 write_stream（流式）；这里是给测试与将来的小内容留的形态
pub fn write(origin: &Path, bytes: &[u8]) -> Result<Backup, String> {
    write_in(&backup_dir(), origin, bytes)
}

/// **流式**写备份（生产目录）。见 [`write_stream_in`]。
pub fn write_stream(
    origin: &Path,
    len: u64,
    produce: impl FnMut(&mut dyn std::io::Write) -> Result<(), String>,
) -> Result<Backup, String> {
    write_stream_in(&backup_dir(), origin, len, produce)
}

/// [`write`] 的内核：把 `bytes` 写成 `origin` 在 `dir` 里的备份。
///
/// # 为什么目录是参数
///
/// `backup_dir()` 读 `%LOCALAPPDATA%`，而**改自己的进程环境**在并行测试里是雷区
/// （P5 踩过的「断言外部可变状态」那一类）。所以目录从外面传进来 —— 生产路径由
/// [`write`] 传真实目录，测试各自传自己的 `.pdc-tmp/`。
///
/// # 为什么这里**不做**原子替换
///
/// 备份不是「用户的正式文件」，它只有一个读者（下次启动的我们）。最坏情形是「备份
/// 写坏了，下次发现它是空文件」—— 那时用户本来就还有原文件。为此多写一遍落盘
/// （`FlushFileBuffers`）会让**关窗**多等几百毫秒，而关窗是用户已经决定离开的时刻。
/// **唯一要保证的是不覆盖旧备份**（文件名带时间戳 + pid）。
///
/// # 为什么写完要清掉更早的备份
///
/// 见模块文档「备份什么时候清理」第 2 条。只清**同一个原文件**（同一 hash）的，
/// 绝不碰别人的。
#[allow(dead_code)] // 同上：生产路径走 `write_stream_in`
pub fn write_in(dir: &Path, origin: &Path, bytes: &[u8]) -> Result<Backup, String> {
    write_stream_in(dir, origin, bytes.len() as u64, |out| {
        std::io::Write::write_all(out, bytes).map_err(|e| format!("写备份失败：{e}"))
    })
}

/// **流式**写备份：`produce` 把内容一块一块写进 `out`，本函数只管目录、文件名与清理。
///
/// # 为什么需要它（1 GiB 文档的 1 GiB 分配）
///
/// [`write_in`] 收的是 `&[u8]`，于是调用方必须先 `doc.read_range(0, len)` 把**整份
/// 文档**读进内存 —— 1 GiB 文档写备份就要分配 1 GiB，而 SPEC §1.3 的预算是 50 MB。
/// 关窗路径上那一次全文读本来就不便宜（0.5–1 s），再叠一份与文件等大的分配是纯浪费：
/// 保存路径早就用 [`projectdocs_core::save`] 的"一段一块缓冲"写法解决了同一个问题，
/// 备份没有理由不吃同一份红利。
///
/// `len` 只用于记账（`Backup::bytes`）与"写少了要报错"的判断：真实写出去多少由
/// 写入端决定，`BufWriter` 的缓冲在返回前会被 flush 掉。
pub fn write_stream_in(
    dir: &Path,
    origin: &Path,
    len: u64,
    mut produce: impl FnMut(&mut dyn std::io::Write) -> Result<(), String>,
) -> Result<Backup, String> {
    if !ensure_dir(dir) {
        return Err(format!("建不出备份目录 {}", dir.display()));
    }
    let stamp = Stamp::now();
    let name = backup_file_name(origin, &stamp, std::process::id());
    let path = dir.join(&name);
    // 64 KiB 的 BufWriter：文档侧的块是 4 MiB，这里只是把小块写在凑成大块系统调用。
    let file = match std::fs::File::create(&path) {
        Ok(f) => f,
        Err(e) => return Err(format!("写备份失败 {}：{e}", path.display())),
    };
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, file);
    if let Err(e) = produce(&mut out) {
        drop(out);
        // 半截的备份没有价值，而且名字里带时间戳 —— 留着只会毒害下次启动的恢复提示。
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    if let Err(e) = std::io::Write::flush(&mut out) {
        drop(out);
        let _ = std::fs::remove_file(&path);
        return Err(format!("写备份失败 {}：{e}", path.display()));
    }
    drop(out);
    prune_older(dir, &path_hash(origin), &path);
    Ok(Backup {
        path,
        bytes: len,
        stamp,
    })
}

/// 删掉 `origin` 的**全部**备份（保存成功之后调用）。
///
/// 返回删掉了几个。删除失败不算错（备份留着不影响正确性，只是多占一点空间）。
pub fn discard_for(origin: &Path) -> usize {
    discard_in(&backup_dir(), origin)
}

/// [`discard_for`] 的内核（目录是参数，理由同 [`write_in`]）。
pub fn discard_in(dir: &Path, origin: &Path) -> usize {
    let hash = path_hash(origin);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(b) = parse_backup_name(&name) else {
            continue;
        };
        if b.hash == hash && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// 删掉同一原文件的更早备份（保留 `keep`）。
fn prune_older(dir: &Path, hash: &str, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p == keep {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(b) = parse_backup_name(&name) else {
            continue;
        };
        if b.hash == hash {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// 找到 `origin` 最近的一份**未过期**备份。
///
/// # 只认「最近 [`STALE_DAYS] 天」
///
/// 一条「三个月前的备份」的提示只会训练用户无脑点掉它（然后真的出事那天也点掉）。
/// 更早的备份不删，只是不提示 —— 用户真想找的时候去那个目录翻。
pub fn find_for(origin: &Path) -> Option<Backup> {
    find_in(&backup_dir(), origin)
}

/// [`find_for`] 的内核（目录是参数，理由同 [`write_in`]）。
pub fn find_in(dir: &Path, origin: &Path) -> Option<Backup> {
    let hash = path_hash(origin);
    let rd = std::fs::read_dir(dir).ok()?;
    let today = Stamp::now().day_number();
    let mut best: Option<(String, PathBuf, u64)> = None;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(b) = parse_backup_name(&name) else {
            continue;
        };
        if b.hash != hash {
            continue;
        }
        let stamp = Stamp {
            year: b.stamp[0..4].parse().unwrap_or(0),
            month: b.stamp[4..6].parse().unwrap_or(0),
            day: b.stamp[6..8].parse().unwrap_or(0),
            hour: b.stamp[9..11].parse().unwrap_or(0),
            minute: b.stamp[11..13].parse().unwrap_or(0),
            second: b.stamp[13..15].parse().unwrap_or(0),
        };
        let age = today - stamp.day_number();
        if is_stale(age, stale_days()) {
            continue;
        }
        let Ok(meta) = e.metadata() else {
            continue;
        };
        // 时间戳是定宽的（`yyyymmdd-hhmmss`），按字符串比就是按时间比。
        let key = b.stamp.clone();
        let better = match &best {
            Some((k, _, _)) => key > *k,
            None => true,
        };
        if better {
            best = Some((key, e.path(), meta.len()));
        }
    }
    let (stamp_text, path, bytes) = best?;
    Some(Backup {
        path,
        bytes,
        stamp: Stamp {
            year: stamp_text[0..4].parse().ok()?,
            month: stamp_text[4..6].parse().ok()?,
            day: stamp_text[6..8].parse().ok()?,
            hour: stamp_text[9..11].parse().ok()?,
            minute: stamp_text[11..13].parse().ok()?,
            second: stamp_text[13..15].parse().ok()?,
        },
    })
}

// ── 提示文案 ──────────────────────────────────────────────────────────────

/// 「发现备份」的提示文字（正文区顶部那一条，**可以**长一点）。
///
/// 需求原文：「提示『发现上次未保存的备份，是否恢复？』」。这里必须出现：
/// ① 原文件名 ② 时间。两句都校验在 `recovery::tests` 里。
pub fn notice_text(origin: &Path, backup: &Backup) -> String {
    let name = origin
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| origin.display().to_string());
    format!(
        "发现 {} 在 {} 的未保存备份（{}），是否恢复？打开备份：{}",
        name,
        backup.stamp.text_human(),
        human_bytes_short(backup.bytes),
        backup.path.display()
    )
}

/// 字节数的人读形式（`2.0 KiB` / `815 字节`）。
///
/// 为什么不直接用 `core::save::human_bytes`：它的最小单位是 `KiB`（保存路径上的数字
/// 都在 MB 以上），而一份备份常常只有几百字节 —— 「0.0 KiB」会让用户以为文件是空的。
fn human_bytes_short(n: u64) -> String {
    if n < 1024 {
        return format!("{n} 字节");
    }
    projectdocs_core::human_bytes(n)
}

impl Stamp {
    /// `2026-11-24 15:30:12`（提示文字用）。
    pub fn text_human(&self) -> String {
        BackupName {
            origin_name: String::new(),
            stamp: self.text(),
            hash: String::new(),
        }
        .human_time()
    }
}

/// 状态栏的**短**版本（本机 200% 缩放下状态栏只有约 71 个码元）。
pub fn notice_short() -> &'static str {
    "⚠ 发现上次未保存的备份（按 Ctrl+Shift+S 另存回原位）"
}

#[cfg(test)]
mod tests;
