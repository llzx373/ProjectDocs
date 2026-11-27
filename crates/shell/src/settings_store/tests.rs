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
