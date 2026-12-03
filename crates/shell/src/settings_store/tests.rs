//! `settings_store` 的写通道测试：校验、持久化、恢复默认、失败回滚。

use super::*;
use crate::settings_schema::{spec, Value};

fn spec_of(key: &str) -> &'static crate::settings_schema::Spec {
    spec(key).unwrap_or_else(|| panic!("{key} 不在 schema 里"))
}

fn store(dir: &projectdocs_testutil::TempDir) -> Store {
    Store::at(dir.path().join("settings.txt"))
}

#[test]
fn load_reads_an_existing_file() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "load");
    std::fs::write(dir.path().join("settings.txt"), "theme=light\nfuture=1\n").unwrap();
    let store = store(&dir);
    assert_eq!(store.settings().get("theme"), Some("light"));
    assert_eq!(store.settings().get("future"), Some("1"), "未知键也要读进来");
}

#[test]
fn set_persists_and_keeps_unknown_keys_and_comments() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "set");
    let path = dir.path().join("settings.txt");
    std::fs::write(&path, "# 注释\nfuture_key=keep-me\n").unwrap();
    let theme = spec_of("theme");
    let mut store = store(&dir);
    store
        .set(theme, &Value::Enum("monokai"))
        .expect("写入必须成功");
    assert_eq!(store.settings().get("theme"), Some("monokai"), "内存必须更新");

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("theme=monokai"), "{text}");
    assert!(text.contains("# 注释"), "注释必须保留");
    assert!(text.contains("future_key=keep-me"), "未知键必须保留");
}

#[test]
fn reset_removes_the_key_from_disk_and_memory() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "reset");
    let path = dir.path().join("settings.txt");
    std::fs::write(&path, "# 注释\ntheme=light\nfuture_key=keep-me\n").unwrap();
    let theme = spec_of("theme");
    let mut store = store(&dir);
    store.reset(theme).expect("恢复默认必须成功");
    assert_eq!(store.settings().get("theme"), None, "内存里不能留这一行");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("theme="), "文件里不能留这一行：{text}");
    assert!(text.contains("# 注释"));
    assert!(text.contains("future_key=keep-me"));
}

#[test]
fn invalid_value_is_rejected_without_touching_disk_or_memory() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "invalid");
    let path = dir.path().join("settings.txt");
    std::fs::write(&path, "theme=dark\n").unwrap();
    let limit = spec_of("convert_limit_mb");
    let mut store = store(&dir);
    let err = store
        .set(limit, &Value::Int(0))
        .expect_err("0 必须被 schema 拒绝");
    assert!(err.contains("convert_limit_mb"), "错误文案要带键名：{err}");
    assert_eq!(store.settings().get("convert_limit_mb"), None);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text, "theme=dark\n", "文件必须一个字节都没变");
}

#[test]
fn a_failed_save_keeps_memory_and_disk_unchanged() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "fail");
    // 路径本身是一个**目录**：save_to 的原子替换必然失败。
    let target = dir.path().join("settings.txt");
    std::fs::create_dir(&target).unwrap();
    let mut store = Store::at(target.clone());
    let theme = spec_of("theme");
    let err = store
        .set(theme, &Value::Enum("light"))
        .expect_err("替换目录必须失败");
    assert!(err.contains("设置文件写不了"), "{err}");
    assert_eq!(store.settings().get("theme"), None, "内存必须回滚");
    assert!(target.is_dir(), "目标不能被换成文件");
}

#[test]
fn no_path_is_a_readable_error_instead_of_a_silent_success() {
    let mut store = Store::default();
    let theme = spec_of("theme");
    let err = store
        .set(theme, &Value::Enum("light"))
        .expect_err("没有路径时必须报错");
    assert!(err.contains("LOCALAPPDATA"), "{err}");
    assert_eq!(store.settings().get("theme"), None);
}

/// **切片 F2**：`set_many` 把两个键**一次**写回 —— 中间不存在「新字号 + 旧行高」
/// 的半截文件，且未知键 / 注释照旧保留。
///
/// # 红法
///
/// 用两次 `set` 代替 `set_many` 时，第一次写盘已经把 `font.size` 改成 17；
/// 若在第二次写盘前制造失败（见 `set_many_is_all_or_nothing`），磁盘上就会留下
/// 17 + 20 的组合 —— 那正是这里要排除的状态。
#[test]
fn set_many_writes_both_keys_in_one_atomic_file() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "many");
    let path = dir.path().join("settings.txt");
    std::fs::write(&path, "# 用户注释\nfuture_key=keep-me\nfont.size=15\n").unwrap();
    let mut store = store(&dir);
    let size = spec_of("font.size");
    let line = spec_of("font.line_height");
    store
        .set_many(&[
            (size, Value::Int(17)),
            (line, Value::Int(22)),
        ])
        .expect("两个键一起写必须成功");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("font.size=17"), "{text}");
    assert!(text.contains("font.line_height=22"), "{text}");
    assert!(text.contains("# 用户注释"), "注释必须保留：{text}");
    assert!(text.contains("future_key=keep-me"), "未知键必须保留：{text}");
    assert_eq!(store.settings().get("font.size"), Some("17"));
    assert_eq!(store.settings().get("font.line_height"), Some("22"));
}

/// **切片 F2**：`set_many` 里任何一项非法或写盘失败 → **两个键都不变**。
#[test]
fn set_many_is_all_or_nothing() {
    let dir = projectdocs_testutil::TempDir::new("shell/settings_store", "many-fail");
    let path = dir.path().join("settings.txt");
    std::fs::write(&path, "font.size=15\nfont.line_height=20\n").unwrap();
    let mut store = store(&dir);
    let size = spec_of("font.size");
    let line = spec_of("font.line_height");
    // 第二项越界（行高上限 48）→ 第一项也不能落盘。
    let err = store
        .set_many(&[(size, Value::Int(17)), (line, Value::Int(99))])
        .expect_err("越界值必须被 schema 拒绝");
    assert!(err.contains("font.line_height"), "{err}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("font.size=15"), "第一项不能被写进去：{text}");
    assert!(!text.contains("font.size=17"), "{text}");
    assert_eq!(store.settings().get("font.size"), Some("15"), "内存也不变");
}
