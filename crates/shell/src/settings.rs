//! **设置页面 P1 基础**：`settings.txt` 的读写模型。
//!
//! 当前只做「键=值」文本，保留注释与未知键（向前兼容）。设置页 UI 尚未实现；
//! 本模块先给 P1 的 schema 与测试，避免以后把解析逻辑写进窗口过程。

// P1 只落模型，UI 接线前没有生产读点。
#![allow(dead_code)]

use std::collections::BTreeMap;

/// 一份设置文件：已知键按类型读取，未知键原样保留。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    values: BTreeMap<String, String>,
    /// 原始行（含注释与空行）中不属于已知键的部分，写回时保留。
    unknown_lines: Vec<String>,
}

impl Settings {
    /// 解析 `key=value`；`#` 开头为注释。重复键后者覆盖前者。
    pub fn parse(text: &str) -> Self {
        let mut values = BTreeMap::new();
        let mut unknown_lines = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                unknown_lines.push(raw.to_string());
                continue;
            }
            match line.split_once('=') {
                Some((k, v)) if !k.trim().is_empty() => {
                    values.insert(k.trim().to_string(), v.trim().to_string());
                }
                _ => unknown_lines.push(raw.to_string()),
            }
        }
        Self {
            values,
            unknown_lines,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key)?.parse().ok().filter(|v| *v > 0)
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.values.insert(key.to_string(), value.into());
    }

    /// 删掉一个键（「恢复默认」= 从文件里去掉它，而不是写一个和默认一样的值）。
    ///
    /// # 为什么删而不是写默认值
    ///
    /// 写默认值会让文件里**长期留着一行用户从没选过的东西**：以后默认值改了
    /// （比如转码上限从 1024 变成 2048），这一行就会把旧默认钉死，而用户以为
    /// 自己在用默认值。删掉之后「没设置」与「默认值」重新是同一件事。
    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }

    /// 写回：已知键排序输出，保留原注释/未知行。
    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.unknown_lines {
            out.push_str(line);
            out.push('\n');
        }
        for (k, v) in &self.values {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        out
    }

    /// 写到 `path`：**临时文件 + 原子替换**（与保存文档同一条纪律）。
    ///
    /// # 为什么用 `save::sys::replace_file` 而不是 `fs::write`
    ///
    /// 因为一次写了一半的设置比没有设置更糟：`settings.txt` 里多一行半截的数字，
    /// 下一次启动就会把一个「用户从没写过的值」当成他的选择。`fs::rename` 在
    /// Windows 上**不覆盖**已存在的目标，所以覆盖式替换只能走 `ReplaceFileW` /
    /// `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` —— 那两条已经由保存路径的
    /// `replace_file` 实现并有自己的测试，这里复用它，不写第二份。
    ///
    /// # 失败时旧文件**原样保留**
    ///
    /// 替换是最后一步：写临时文件失败就删掉临时文件返回错误，替换失败同样删掉
    /// 临时文件 —— 目标文件在两种失败下都没有被碰过。
    ///
    /// # 静默失败的边界
    ///
    /// 本函数**返回**错误，但**不打印、不弹窗**：调用方（设置页）负责把它变成一句
    /// 状态栏提示。启动路径不调用它（设置页 P1 只读；P2 只在用户按键之后写）。
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "设置文件路径没有父目录",
            )
        })?;
        std::fs::create_dir_all(parent)?;
        let temp = temp_path(path);
        let written = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(self.render().as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(e) = written {
            // 写入中途失败：把半截临时文件删掉（删不掉也只剩一个 .pdcset.<pid>，
            // 不会被当成设置文件读）。
            let _ = std::fs::remove_file(&temp);
            return Err(e);
        }
        match projectdocs_core::save::sys::replace_file(path, &temp) {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&temp);
                Err(std::io::Error::other(format!("原子替换失败：{e}")))
            }
        }
    }

    /// 写回默认路径（`%LOCALAPPDATA%\ProjectDocs\settings.txt`）。
    pub fn save(&self) -> std::io::Result<()> {
        let path = path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "取不到 LOCALAPPDATA，设置文件没有默认位置",
            )
        })?;
        self.save_to(&path)
    }
}

/// 设置文件的路径：`%LOCALAPPDATA%\ProjectDocs\settings.txt`。
///
/// # 为什么它是**唯一**的路径定义
///
/// `save_format::settings_path` 与设置页都从这里取 —— 两个地方各拼一次路径，
/// 迟早会出现「保存时写 A、读取时读 B」而没有任何测试能发现（两处都自洽）。
/// 取不到 `LOCALAPPDATA` 时返回 `None`：调用方静默用默认值（设置不是启动阻塞项）。
pub fn path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| {
        std::path::PathBuf::from(base)
            .join("ProjectDocs")
            .join("settings.txt")
    })
}

/// 设置文件的大小上限（字节）。
///
/// 设置文件是**用户可改的**，而它现在在首帧之前读一次（`app::startup_prefs`）：
/// 一行手滑写进去几 MB 的垃圾不该拖慢启动。超过上限按「没有设置」处理 ——
/// 与「文件不存在」同一条路径。
pub const MAX_BYTES: u64 = 64 * 1024;

/// 读设置文件；不存在 / 读不到 / 太大 / 没有 `LOCALAPPDATA` → `None`。
///
/// 生产路径现在有三处：`save_format::limit_mb`、`app::startup_prefs`（首帧前的
/// 两项偏好）与设置页的写通道（它拿返回值做**改写**的底稿 —— 于是「读进来的
/// 未知键」与「写回去的未知键」是同一份对象，不经过文本转手）。
pub fn load() -> Option<Settings> {
    load_at(&path()?)
}

/// 读指定路径（`load` 的实现；测试不碰真实 `%LOCALAPPDATA%`）。
pub fn load_at(path: &std::path::Path) -> Option<Settings> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut settings = Settings::parse(&text);
    // **P6**：读进来的旧文件在内存里补到当前版本；用户下一次保存时写回。
    migrate(&mut settings);
    Some(settings)
}

/// 临时文件路径：与目标**同目录、同主名**，加 `.pdcset.<pid>` 后缀。
///
/// 与保存路径的 `sibling()` 同一条理由（`a.tar.gz` 用 `with_extension` 会变成
/// `a.tar.pdtmp`，与目标主名不同，崩溃后残留的用户认不出它是谁的）；这里更简单 ——
/// 设置文件只有一个名字，加后缀既一眼可辨，也不会与 `settings.txt` 本身混淆。
fn temp_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_else(|| std::ffi::OsString::from("settings.txt"));
    name.push(format!(".pdcset.{}", std::process::id()));
    path.with_file_name(name)
}

/// 一个设置值**由谁提供**（设置页面 P1 要显示“谁生效”）。
///
/// 用枚举而不是 `&'static str`：来源是要被**比较**的（设置页按来源着色、
/// 单测断言优先级），字符串比较会把「环境变量」写错一个字变成静默不等的判据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// 环境变量（优先级最高 —— 它是最容易临时改、也最容易忘的那个）。
    Env,
    /// `%LOCALAPPDATA%\ProjectDocs\settings.txt`。
    File,
    /// 代码里的默认值（没有配置时）。
    Default,
}

impl Origin {
    /// 设置页上显示的中文短标签。
    pub fn label(self) -> &'static str {
        match self {
            Origin::Env => "环境变量",
            Origin::File => "设置文件",
            Origin::Default => "默认值",
        }
    }
}

/// 一个设置值及其来源（设置页面 P1 要显示“谁生效”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved<T> {
    pub value: T,
    pub origin: Origin,
}

/// 解析转换上限：环境变量 > 设置文件 > 默认 1024。
pub fn resolve_convert_limit(env: Option<&str>, file: Option<&str>) -> Resolved<u64> {
    let parsed = file.map(Settings::parse);
    resolve_convert_limit_in(env, parsed.as_ref())
}

/// 同 [`resolve_convert_limit`]，但底稿是**已经解析好**的设置。
///
/// 设置页的写通道手里就是一份 [`Settings`]（它要保住未知键与注释），不必把它
/// 再渲染回文本、再解析一次 —— 那条往返里任何一个格式化偏差都会让「页面上显示的
/// 上限」与「保存时用的上限」不是同一件事。
pub fn resolve_convert_limit_in(env: Option<&str>, file: Option<&Settings>) -> Resolved<u64> {
    if let Some(v) = env.and_then(|v| v.parse().ok()).filter(|v| *v > 0) {
        return Resolved { value: v, origin: Origin::Env };
    }
    if let Some(v) = file.and_then(|s| s.get_u64("convert_limit_mb")) {
        return Resolved { value: v, origin: Origin::File };
    }
    Resolved { value: 1024, origin: Origin::Default }
}

/// **P6**：设置文件的格式版本（`version=N`）。
///
/// # 为什么是「缺省也算 0」
///
/// 早期的设置文件没有这一行；把它当成 0 之后，「没有 version」与「version=0」走
/// 同一条迁移路径，不需要两套判断。
pub const VERSION: u64 = 1;

/// 文件里写的版本（缺省 / 非法 → 0）。
pub fn stored_version(settings: &Settings) -> u64 {
    settings
        .get("version")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// 逐版迁移（目前只有 0 → 1：补上 `version`）。返回**是否改动过**。
///
/// 迁移只做**加法**：不删用户的键、不改已有值。更高版本（用户手改出来的
/// `version=99`）不降级 —— 那会被当成「未来版本」，本次运行按原样读，不写回。
pub fn migrate(settings: &mut Settings) -> bool {
    let stored = stored_version(settings);
    if stored >= VERSION {
        return false;
    }
    settings.set("version", VERSION.to_string());
    true
}

/// 一次导入的结果（`--import-settings` 与设置页将来都可能用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// 覆盖了已有键。
    pub updated: usize,
    /// 新增的键。
    pub added: usize,
    /// 导入文件里**不是已知设置**的键（照样导入，向前兼容）。
    pub unknown: usize,
    /// 已知键但值非法 —— 跳过并在 `invalid` 里带原因。
    pub invalid: Vec<(String, String)>,
    /// 是否补写了版本号。
    pub migrated: bool,
}

impl ImportReport {
    /// 一行给人看的话（CLI 直接打印）。
    pub fn summary(&self) -> String {
        let mut s = format!("导入 {} 个键（新增 {}，覆盖 {}", self.updated + self.added, self.added, self.updated);
        if self.unknown > 0 {
            s.push_str(&format!("，未知键 {} 个已原样保留", self.unknown));
        }
        if !self.invalid.is_empty() {
            s.push_str(&format!("，跳过 {} 个非法值", self.invalid.len()));
        }
        if self.migrated {
            s.push_str("，已补写版本号");
        }
        s.push('）');
        s
    }
}

/// 把 `imported` 合并进 `base`：导入的键覆盖同名键，其余保留。
///
/// 已知键按 schema 校验；非法值**不写**（否则一次导入就能把设置页变成一片红）。
pub fn merge_into(base: &mut Settings, imported: &Settings) -> ImportReport {
    let mut report = ImportReport::default();
    for (key, value) in &imported.values {
        match crate::settings_schema::spec(key) {
            Some(spec) => match crate::settings_schema::parse(spec, value) {
                Ok(_) => {
                    if base.get(key).is_some() {
                        report.updated += 1;
                    } else {
                        report.added += 1;
                    }
                    base.set(key, value.clone());
                }
                Err(e) => report
                    .invalid
                    .push((key.clone(), e.message(spec))),
            },
            None => {
                report.unknown += 1;
                if base.get(key).is_some() {
                    report.updated += 1;
                } else {
                    report.added += 1;
                }
                base.set(key, value.clone());
            }
        }
    }
    report.migrated = migrate(base);
    report
}

/// 导出到 `path`：当前设置（含未保存的默认值）+ 版本号，原子写。
pub fn export_to(path: &std::path::Path, settings: &Settings) -> std::io::Result<()> {
    let mut out = settings.clone();
    migrate(&mut out);
    out.save_to(path)
}

/// 从 `source` 导入到 `target`（目标文件是设置文件本身）。
///
/// 读不到 `source` → `Err`；目标写失败也 `Err`，且旧目标**原样保留**
/// （`save_to` 的原子替换保证）。
pub fn import_to(
    source: &std::path::Path,
    target: &std::path::Path,
) -> std::io::Result<ImportReport> {
    let imported = load_at(source).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("读不到导入文件：{}", source.display()),
        )
    })?;
    let mut base = load_at(target).unwrap_or_default();
    let report = merge_into(&mut base, &imported);
    base.save_to(target)?;
    Ok(report)
}

/// **P6**：`--export-settings <路径>` / `--import-settings <路径>`。
///
/// 在 `args::parse` **之前**处理：这两个开关不打开窗口，也不需要 `ParsedArgs`
/// 的四个构造点各加一个字段。返回 `Some(退出码)` = 本次进程只干这件事。
pub fn cli(argv: &[String]) -> Option<i32> {
    let mut export = None;
    let mut import = None;
    let mut saw_flag = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--export-settings" => {
                saw_flag = true;
                export = argv.get(i + 1).cloned();
            }
            "--import-settings" => {
                saw_flag = true;
                import = argv.get(i + 1).cloned();
            }
            _ => {}
        }
        i += 1;
    }
    if !saw_flag {
        return None;
    }
    if export.is_none() && import.is_none() {
        eprintln!("settings：--export-settings / --import-settings 都需要一个路径");
        return Some(2);
    }
    // 三种组合：只导出（默认设置 → 指定路径）、只导入（指定文件 → 默认位置）、
    // 两个都给（先合并再导出到第一个路径）。
    let result = match (export, import) {
        (Some(out), Some(src)) => {
            import_to(std::path::Path::new(&src), std::path::Path::new(&out)).map(|r| r.summary())
        }
        (Some(out), None) => {
            let base = load().unwrap_or_default();
            export_to(std::path::Path::new(&out), &base)
                .map(|_| {
                    let mut clone = base.clone();
                    migrate(&mut clone);
                    format!("导出 {} 个键", clone.values.len())
                })
        }
        (None, Some(src)) => {
            let Some(target) = path() else {
                eprintln!("settings：取不到 LOCALAPPDATA，没有默认设置位置");
                return Some(1);
            };
            import_to(std::path::Path::new(&src), &target).map(|r| r.summary())
        }
        (None, None) => unreachable!(),
    };
    match result {
        Ok(summary) => {
            println!("settings：{summary}");
            Some(0)
        }
        Err(e) => {
            eprintln!("settings：{e}");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_migration_is_additive_and_idempotent() {
        let mut s = Settings::parse("theme=light\nfuture_key=1\n");
        assert_eq!(stored_version(&s), 0);
        assert!(migrate(&mut s), "0 → 1 要补版本号");
        assert_eq!(s.get("version"), Some("1"));
        assert_eq!(s.get("theme"), Some("light"));
        assert_eq!(s.get("future_key"), Some("1"), "迁移只做加法");
        assert!(!migrate(&mut s), "已经是 1 就不再动");
        // 更高的版本（用户手改 / 未来版本）不降级。
        let mut s = Settings::parse("version=99\ntheme=dark\n");
        assert!(!migrate(&mut s));
        assert_eq!(s.get("version"), Some("99"));
    }

    #[test]
    fn merge_counts_updated_added_unknown_and_invalid() {
        let mut base = Settings::parse("theme=dark\nwrap=false\n");
        let imported = Settings::parse(
            "theme=light\nsave_encoding_target=bogus\nkeymap.custom=ctrl+p=quick_open\nfuture.key=1\n",
        );
        let report = merge_into(&mut base, &imported);
        assert_eq!(report.updated, 1, "theme 覆盖");
        assert_eq!(report.added, 2, "keymap.custom + future.key；版本号算「迁移」");
        assert_eq!(report.unknown, 1, "future.key 不是已知设置，照导入并记未知");
        assert_eq!(report.invalid.len(), 1, "bogus 枚举值被跳过");
        assert_eq!(base.get("theme"), Some("light"));
        assert_eq!(base.get("wrap"), Some("false"), "导入文件没提到的键要保留");
        assert_eq!(base.get("save_encoding_target"), None, "非法值不写");
        assert_eq!(base.get("version"), Some("1"), "导入时补版本号");
        assert!(report.summary().contains("已补写版本号"));
    }

    #[test]
    fn export_and_import_round_trip_through_files() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "p6-roundtrip");
        let out = dir.path().join("exported.txt");
        let mut s = Settings::parse("theme=light\nwrap=true\n");
        export_to(&out, &s).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("version=1"), "导出必须带版本号：{text}");
        assert!(text.contains("theme=light"));

        let target = dir.path().join("target.txt");
        std::fs::write(&target, "theme=dark\nindent.width=2\n").unwrap();
        let report = import_to(&out, &target).unwrap();
        assert!(report.invalid.is_empty());
        let merged = load_at(&target).unwrap();
        assert_eq!(merged.get("theme"), Some("light"), "导入覆盖");
        assert_eq!(merged.get("wrap"), Some("true"), "导入新增");
        assert_eq!(merged.get("indent.width"), Some("2"), "目标里原有的键保留");

        // 读不到的导入文件 → 错误，目标文件不被碰。
        let err = import_to(&dir.path().join("missing.txt"), &target);
        assert!(err.is_err());
        assert_eq!(load_at(&target).unwrap().get("theme"), Some("light"));
    }

    #[test]
    fn the_cli_only_answers_the_two_settings_flags() {
        assert_eq!(cli(&[]), None);
        assert_eq!(cli(&["--version".into()]), None);
        assert_eq!(cli(&["--export-settings".into()]), Some(2), "缺路径是用法错误");
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "p6-cli");
        let out = dir.path().join("cli-export.txt");
        let code = cli(&[
            "--export-settings".into(),
            out.display().to_string(),
        ]);
        assert_eq!(code, Some(0));
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("version=1"));
    }
    #[test]
    fn limit_precedence_is_env_then_file_then_default() {
        assert_eq!(
            resolve_convert_limit(Some("64"), Some("convert_limit_mb=8")),
            Resolved { value: 64, origin: Origin::Env }
        );
        assert_eq!(
            resolve_convert_limit(None, Some("convert_limit_mb=8")),
            Resolved { value: 8, origin: Origin::File }
        );
        assert_eq!(
            resolve_convert_limit(None, None),
            Resolved { value: 1024, origin: Origin::Default }
        );
        assert_eq!(resolve_convert_limit(None, None).origin.label(), "默认值");
    }

    #[test]
    fn parse_render_keeps_comments_and_values() {
        let s = Settings::parse("# 注释\nconvert_limit_mb=2048\n\nfoo = bar\n");
        assert_eq!(s.get_u64("convert_limit_mb"), Some(2048));
        assert_eq!(s.get("foo"), Some("bar"));
        let text = s.render();
        assert!(text.contains("# 注释"));
        assert!(text.contains("convert_limit_mb=2048"));
        assert!(text.contains("foo=bar"));
    }

    #[test]
    fn invalid_values_fall_back_to_none() {
        let s = Settings::parse("convert_limit_mb=0\nx=abc\n");
        assert_eq!(s.get_u64("convert_limit_mb"), None);
        assert_eq!(s.get_u64("x"), None);
    }

    /// 目录里有没有残留的临时文件（`*.pdcset.<pid>`）。
    fn has_temp_file(dir: &std::path::Path) -> bool {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .any(|e| e.file_name().to_string_lossy().contains(".pdcset."))
            })
            .unwrap_or(false)
    }

    #[test]
    fn save_to_round_trips_values_and_keeps_unknown_lines() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "save-roundtrip");
        let target = dir.path().join("settings.txt");
        let mut s = Settings::parse("# 我的注释\nconvert_limit_mb=2048\nfuture_key=keep-me\n");
        s.set("convert_limit_mb", "64");
        s.set("theme", "monokai");
        s.save_to(&target).expect("写回必须成功");

        let text = std::fs::read_to_string(&target).expect("读回");
        let back = Settings::parse(&text);
        assert_eq!(back.get_u64("convert_limit_mb"), Some(64), "新值必须落盘");
        assert_eq!(back.get("theme"), Some("monokai"));
        assert!(text.contains("# 我的注释"), "注释必须保留");
        assert!(text.contains("future_key=keep-me"), "未知键必须保留");
        assert!(!has_temp_file(dir.path()), "成功路径不能留下临时文件");
    }

    #[test]
    fn save_to_creates_the_parent_directory() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "save-mkdir");
        // 父目录不存在：`save_to` 负责建出来（`settings.txt` 自己的目录在有设置
        // 之前可能从来没人建过 —— 程序从不主动创建它）。
        let target = dir.path().join("nested").join("deeper").join("settings.txt");
        let mut s = Settings::default();
        s.set("convert_limit_mb", "8");
        s.save_to(&target).expect("必须建父目录");
        assert_eq!(
            Settings::parse(&std::fs::read_to_string(&target).unwrap()).get_u64("convert_limit_mb"),
            Some(8)
        );
    }

    #[test]
    fn save_to_failure_keeps_the_old_file_and_leaves_no_temp() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "save-fail");
        // 目标位置是一个**目录** —— `replace_file` 必须失败（不能把目录换成文件）。
        let target = dir.path().join("settings.txt");
        std::fs::create_dir(&target).expect("建目录");
        let mut s = Settings::default();
        s.set("convert_limit_mb", "8");
        let err = s.save_to(&target).expect_err("替换目录必须失败");
        assert!(
            !err.to_string().is_empty(),
            "失败必须带一句能显示给用户的话"
        );
        assert!(target.is_dir(), "失败不能动目标（这里它还是那个目录）");
        assert!(!has_temp_file(dir.path()), "失败路径必须删掉临时文件");
    }

    #[test]
    fn temp_path_sits_next_to_the_target_and_names_the_process() {
        let target = std::path::Path::new(r"C:\x\ProjectDocs\settings.txt");
        let temp = temp_path(target);
        assert_eq!(temp.parent(), target.parent(), "临时文件必须与目标同目录");
        let name = temp.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("settings.txt.pdcset."));
        assert!(name.ends_with(&std::process::id().to_string()));
    }
    #[test]
    fn load_at_reads_a_small_file() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "load-small");
        let path = dir.path().join("settings.txt");
        std::fs::write(&path, "theme=light\n").unwrap();
        let loaded = load_at(&path).expect("小文件必须读出来");
        assert_eq!(loaded.get("theme"), Some("light"));
    }

    #[test]
    fn load_at_ignores_a_file_over_the_size_cap() {
        let dir = projectdocs_testutil::TempDir::new("shell/settings", "load-cap");
        let path = dir.path().join("settings.txt");
        // 第一行是一个合法设置：如果实现「先读后截断」，它会出现在返回值里 ——
        // 断言 `None` 才能区分「整份忽略」与「读了前 64 KiB」。
        let mut text = String::from("theme=light\n");
        text.push_str(&"#".repeat(MAX_BYTES as usize));
        std::fs::write(&path, &text).unwrap();
        assert!(load_at(&path).is_none(), "超过上限按没有设置处理");
    }
}
