use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

thread_local! {
    static DIRECTORIES: RefCell<BTreeMap<&'static str, PathBuf>> = RefCell::new(BTreeMap::new());
}

pub struct DirectoryOverride {
    key: &'static str,
    previous: Option<PathBuf>,
}

pub fn override_directory(key: &'static str, path: &Path) -> DirectoryOverride {
    let previous = DIRECTORIES.with(|dirs| dirs.borrow_mut().insert(key, path.to_path_buf()));
    DirectoryOverride { key, previous }
}

pub fn directory(key: &'static str) -> Option<PathBuf> {
    DIRECTORIES.with(|dirs| dirs.borrow().get(key).cloned())
}

impl Drop for DirectoryOverride {
    fn drop(&mut self) {
        DIRECTORIES.with(|dirs| {
            let mut dirs = dirs.borrow_mut();
            if let Some(previous) = self.previous.take() {
                dirs.insert(self.key, previous);
            } else {
                dirs.remove(self.key);
            }
        });
    }
}
