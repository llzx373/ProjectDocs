//! **WebView2 运行时检测**：判据是纯逻辑，读注册表 / 目录是薄薄一层。
//!
//! # 一、为什么要自己检测
//!
//! `wry` 在运行时缺失时给的是 `CreateCoreWebView2EnvironmentWithOptions` 的
//! `HRESULT`（`ERROR_FILE_NOT_FOUND` / `0x80070002` 一类），那是**错误**而不是
//! **状态**：用户看到的是「初始化失败：0x80070002」，而真正该说的是「这台机器
//! 没装 WebView2 运行时，点这里装」。所以先看状态，再看错误（ADR §2.2 / SPEC G4）。
//!
//! # 二、三处来源
//!
//! | 来源 | 位置 | 备注 |
//! |---|---|---|
//! | 注册表（每机器） | `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` 的 `pv` | 主流安装方式（Evergreen） |
//! | 注册表（每用户） | `HKCU\Software\Microsoft\EdgeUpdate\Clients\{…}` 的 `pv` | 无管理员权限安装 |
//! | 目录 | `%ProgramFiles(x86)%\Microsoft\EdgeWebView\Application\<版本>\` | 固定版本 / 离线包 |
//!
//! `pv` 为空串或 `0.0.0.0` 表示「装了又删了」——按**未安装**处理（那是 Edge 的
//! 卸载残留，创建 WebView 会失败）。
//!
//! # 三、纯逻辑与 IO 的分界
//!
//! [`classify`] 只吃 [`Facts`]（字符串列表），所以「注册表说 158、目录说 120，
//! 选哪个」「只有 `0.0.0.0` 算不算装了」都能在测试里钉住；[`probe`] 才碰 Win32。
//!
//! # 红法
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「空版本算已安装」 | 删掉 [`classify`] 里 `is_placeholder` 的分支 |
//! | 「旧版本覆盖新版本」 | 把版本比较改成「最后一个」 |

/// 运行时是从哪一处找到的（状态栏 / 诊断用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 注册表（每机器 / 每用户）。
    Registry,
    /// 安装目录。
    Directory,
}

/// 检测事实（纯数据；[`probe`] 负责收集）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// 注册表里读到的 `pv`（可能多个：HKLM + HKCU）。
    pub registry: Vec<String>,
    /// 安装目录下看到的版本目录名。
    pub dirs: Vec<String>,
}

/// 检测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// 没装（或只剩卸载残留）。
    Missing,
    /// 装了；带版本与来源。
    Present {
        /// 版本串（如 `158.0.4370.45`）。
        version: String,
        /// 从哪找到的。
        source: Source,
    },
}

impl Availability {
    /// 运行时可用吗。
    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Present { .. })
    }

    /// 版本串（不可用时 `None`）。
    pub fn version(&self) -> Option<&str> {
        match self {
            Availability::Present { version, .. } => Some(version),
            Availability::Missing => None,
        }
    }
}

/// 纯判据：从事实里挑出**最高**的可用版本。
pub fn classify(facts: &Facts) -> Availability {
    let mut best: Option<(Vec<u64>, String, Source)> = None;
    for version in &facts.registry {
        consider(&mut best, version, Source::Registry);
    }
    for version in &facts.dirs {
        consider(&mut best, version, Source::Directory);
    }
    match best {
        Some((_, version, source)) => Availability::Present { version, source },
        None => Availability::Missing,
    }
}

/// 候选版本里的「卸载残留」：空串 / `0.0.0.0` / 全零。
fn is_placeholder(version: &str) -> bool {
    let trimmed = version.trim();
    if trimmed.is_empty() || trimmed == "0.0.0.0" {
        return true;
    }
    trimmed.split('.').all(|part| part.parse::<u64>() == Ok(0))
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .trim()
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

fn consider(best: &mut Option<(Vec<u64>, String, Source)>, version: &str, source: Source) {
    let trimmed = version.trim();
    if is_placeholder(trimmed) {
        return;
    }
    let key = version_key(trimmed);
    let replace = match best {
        None => true,
        Some((current, _, _)) => key > *current,
    };
    if replace {
        *best = Some((key, trimmed.to_string(), source));
    }
}

/// 真正去读注册表与目录（**只在首次打开预览时调用**；不在启动路径上）。
pub fn probe() -> Availability {
    let facts = collect_facts();
    classify(&facts)
}

/// 收集检测事实（注册表 + 目录）。
pub fn collect_facts() -> Facts {
    let mut facts = Facts::default();
    #[cfg(windows)]
    {
        const CLIENT_ID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        for root in [
            windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
        ] {
            for prefix in [
                r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\",
                r"SOFTWARE\Microsoft\EdgeUpdate\Clients\",
            ] {
                let sub = format!("{prefix}{CLIENT_ID}");
                if let Some(version) = read_registry_string(root, &sub, "pv") {
                    facts.registry.push(version);
                }
            }
        }
        for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
            let Ok(base) = std::env::var(variable) else {
                continue;
            };
            let dir = std::path::Path::new(&base)
                .join("Microsoft")
                .join("EdgeWebView")
                .join("Application");
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    if let Some(name) = entry.file_name().to_str() {
                        facts.dirs.push(name.to_string());
                    }
                }
            }
        }
    }
    facts
}

/// 读一个 `REG_SZ` 值（不存在 / 不是字符串 → `None`）。
#[cfg(windows)]
fn read_registry_string(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};

    let subkey = wide(subkey);
    let value = wide(value);
    let mut buffer = [0u16; 256];
    let mut size = u32::try_from(buffer.len() * 2).ok()?;
    // SAFETY: 两个字符串都以 NUL 结尾且活得比调用久；buffer 的字节数由 size 给出。
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.0 != 0 {
        return None;
    }
    let units = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..units.min(buffer.len())]))
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(registry: &[&str], dirs: &[&str]) -> Facts {
        Facts {
            registry: registry.iter().map(|s| s.to_string()).collect(),
            dirs: dirs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn no_facts_means_missing() {
        assert_eq!(classify(&Facts::default()), Availability::Missing);
        assert!(!Availability::Missing.is_available());
    }

    #[test]
    fn a_registry_version_is_present_from_the_registry() {
        let result = classify(&facts(&["158.0.4370.45"], &[]));
        assert_eq!(
            result,
            Availability::Present {
                version: "158.0.4370.45".into(),
                source: Source::Registry
            }
        );
        assert!(result.is_available());
        assert_eq!(result.version(), Some("158.0.4370.45"));
    }

    #[test]
    fn uninstall_leftovers_are_treated_as_missing() {
        for leftover in ["", "0.0.0.0", "0.0.0"] {
            assert_eq!(
                classify(&facts(&[leftover], &[])),
                Availability::Missing,
                "{leftover:?} 是卸载残留"
            );
        }
    }

    #[test]
    fn the_newest_version_wins_across_sources() {
        let result = classify(&facts(&["120.0.1.0"], &["158.0.4370.45", "130.0.0.1"]));
        assert_eq!(
            result,
            Availability::Present {
                version: "158.0.4370.45".into(),
                source: Source::Directory
            }
        );
        // 数字比较，不是字符串比较：9 < 10。
        let result = classify(&facts(&["9.0.0.0", "10.0.0.0"], &[]));
        assert_eq!(result.version(), Some("10.0.0.0"));
    }

    #[test]
    fn a_directory_only_install_counts() {
        let result = classify(&facts(&[], &["158.0.4370.45"]));
        assert!(result.is_available(), "{result:?}");
    }

    #[test]
    fn probing_the_real_machine_never_panics_and_agrees_with_itself() {
        // 这台机器上装了 WebView2（158.x）；没装的环境也应给出 Missing 而不是 panic。
        let first = probe();
        let second = probe();
        assert_eq!(first, second, "同一台机器两次探测必须一致");
    }
}
