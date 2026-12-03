//! **设置页 P2 的写通道**：内存底稿（[`crate::settings::Settings`]）+ 落盘路径。
//!
//! # 为什么单独一层，而不是让 `Page` 直接写盘
//!
//! [`crate::settings_page::Page`] 是**可测的纯状态机**（查询 / 分类 / 选中 / 滚动），
//! 它不该知道文件、路径与 `ReplaceFileW`。而「改一个设置」恰好是三件事：
//! ① 按 schema 校验；② 原子写回；③ 失败时**内存与文件都不变**。这三件事放在
//! 一起才有意义（拆开就会出现「内存改了、盘没写成」这种半截状态）。
//!
//! # 失败时内存回滚
//!
//! `commit` 先在**副本**上改，写盘成功后才换进 `self.settings` —— 于是任何一次
//! 写盘失败都等价于「这次修改没发生」。这一点被
//! `a_failed_save_keeps_memory_and_disk_unchanged` 钉住。
//!
//! # 为什么它不读环境变量
//!
//! 环境变量是**打开页面那一刻**的快照（`settings_page::Env`），写通道只管文件。
//! 「环境变量优先、所以这一项改文件不生效」这条判断在页面一层（`Item::editable`），
//! 这里看到的就是「文件里这一行」。

use crate::settings::Settings;
use crate::settings_schema::{self as schema, Spec, Value};

/// 设置页的写通道。
#[derive(Debug, Clone, Default)]
pub struct Store {
    /// 文件内容的模型（未知键与注释都在里面，写回时原样保留）。
    settings: Settings,
    /// 落盘路径（`None` = 取不到 `LOCALAPPDATA`，只能只读）。
    path: Option<std::path::PathBuf>,
}

impl Store {
    /// 从默认路径读一份；读不到就是空底稿（并保留路径，第一次写入会建目录）。
    pub fn load() -> Self {
        Self {
            settings: crate::settings::load().unwrap_or_default(),
            path: crate::settings::path(),
        }
    }

    /// 测试用：指定路径（不存在就是一个空底稿）。
    ///
    /// 生产路径只有 [`Store::load`]；测试要能指向 `.pdc-tmp/` 下的临时文件，
    /// 而不是真实用户的 `%LOCALAPPDATA%`。
    #[cfg(test)]
    pub fn at(path: std::path::PathBuf) -> Self {
        let settings = std::fs::read_to_string(&path)
            .ok()
            .map(|text| Settings::parse(&text))
            .unwrap_or_default();
        Self {
            settings,
            path: Some(path),
        }
    }

    /// 当前文件内容的只读视图。
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// 这份底稿要写回哪个文件（测试用 `Store::at`，生产用默认位置；
    /// `None` = 取不到 `LOCALAPPDATA`，只能只读）。
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    /// 改一个键：校验 → 原子写回 → 成功后才进内存。返回一句能显示给用户的话。
    pub fn set(&mut self, spec: &'static Spec, value: &Value) -> Result<(), String> {
        let mut next = self.settings.clone();
        schema::write(&mut next, spec, value).map_err(|e| e.message(spec))?;
        self.commit(next)
    }

    /// 恢复默认：把键从文件里删掉（不是写一个与默认相同的值 —— 见
    /// [`Settings::remove`] 的文档）。
    pub fn reset(&mut self, spec: &'static Spec) -> Result<(), String> {
        let mut next = self.settings.clone();
        next.remove(spec.key);
        self.commit(next)
    }

    /// **切片 F2**：一次改**多个**键，仍然只落一次盘。
    ///
    /// # 为什么需要它
    ///
    /// 缩放一次要同时写 `font.size` 与 `font.line_height`。若调两次 [`Store::set`]，
    /// 第一次写成、第二次失败时磁盘上就留下「新字号 + 旧行高」—— 那是一份
    /// 用户从没选过的组合，而且下一次启动会把它当成他的选择。这里在**副本**上
    /// 改完所有键，再走同一个 `commit`（临时文件 + 原子替换）：要么全成、要么全不成。
    ///
    /// 返回的错误与 [`Store::set`] 同形（带键名的 schema 消息 / 写盘原因），
    /// 调用方直接显示即可。
    pub fn set_many(&mut self, items: &[(&'static Spec, Value)]) -> Result<(), String> {
        let mut next = self.settings.clone();
        for (spec, value) in items {
            schema::write(&mut next, spec, value).map_err(|e| e.message(spec))?;
        }
        self.commit(next)
    }

    /// 写盘并换内存；失败时 `self.settings` **不动**。
    fn commit(&mut self, next: Settings) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Err("取不到设置文件路径（LOCALAPPDATA），本次修改没有保存".to_string());
        };
        match next.save_to(&path) {
            Ok(()) => {
                self.settings = next;
                Ok(())
            }
            Err(e) => Err(format!("设置文件写不了：{e}")),
        }
    }
}

#[cfg(test)]
mod tests;
