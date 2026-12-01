//! 可见文件树的目录监听；事件有界、可取消，溢出必须升级为全量刷新。

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, mpsc};

    use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE, LPARAM, WPARAM};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE,
        FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Threading::{
        CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
    };

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub struct TreeWatch {
        root: PathBuf,
        receiver: mpsc::Receiver<()>,
        overflow: Arc<AtomicBool>,
        failure: Arc<Mutex<Option<String>>>,
        cancel: OwnedHandle,
        join: Option<std::thread::JoinHandle<()>>,
        #[cfg(test)]
        notification_sender: mpsc::SyncSender<()>,
    }

    impl TreeWatch {
        pub fn start(root: &Path, hwnd: windows::Win32::Foundation::HWND) -> Result<Self, String> {
            let cancel = OwnedHandle(unsafe {
                CreateEventW(None, true, false, windows::core::PCWSTR::null())
                    .map_err(|error| format!("创建目录取消事件失败：{error}"))?
            });
            let (sender, receiver) = mpsc::sync_channel(1);
            let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
            #[cfg(test)]
            let notification_sender = sender.clone();
            let overflow = Arc::new(AtomicBool::new(false));
            let failure = Arc::new(Mutex::new(None));
            let root = root.to_path_buf();
            let worker_root = root.clone();
            let worker_overflow = overflow.clone();
            let worker_failure = failure.clone();
            let raw_cancel = cancel.0.0 as usize;
            let raw_hwnd = hwnd.0 as usize;
            let join = std::thread::Builder::new()
                .name("pdc-tree-watch".into())
                .spawn(move || unsafe {
                    run(
                        worker_root,
                        sender,
                        worker_overflow,
                        worker_failure,
                        raw_cancel,
                        raw_hwnd,
                        ready_sender,
                    );
                })
                .map_err(|error| format!("无法启动目录监听：{error}"))?;
            match ready_receiver.recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    unsafe {
                        let _ = SetEvent(cancel.0);
                    }
                    let _ = join.join();
                    return Err(error);
                }
                Err(_) => {
                    unsafe {
                        let _ = SetEvent(cancel.0);
                    }
                    let _ = join.join();
                    return Err("目录监听线程退出但没有报告结果".into());
                }
            }
            Ok(Self {
                root,
                receiver,
                overflow,
                failure,
                cancel,
                join: Some(join),
                #[cfg(test)]
                notification_sender,
            })
        }

        pub fn root(&self) -> &Path {
            &self.root
        }

        pub fn changed(&self) -> bool {
            self.receiver.try_recv().is_ok()
        }

        pub fn take_overflow(&self) -> bool {
            self.overflow.swap(false, Ordering::Relaxed)
        }

        pub fn take_failure(&self) -> Option<String> {
            self.failure
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        }

        #[cfg(test)]
        pub fn inject_overflow(&self) {
            self.overflow.store(true, Ordering::Relaxed);
        }

        #[cfg(test)]
        pub fn is_finished(&self) -> bool {
            self.join.as_ref().is_none_or(|join| join.is_finished())
        }

        #[cfg(test)]
        fn fill_notification_queue(&self) {
            self.notification_sender.try_send(()).unwrap();
        }

        pub fn stop(&mut self) {
            unsafe {
                let _ = SetEvent(self.cancel.0);
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    impl Drop for TreeWatch {
        fn drop(&mut self) {
            self.stop();
        }
    }

    unsafe fn run(
        root: PathBuf,
        sender: mpsc::SyncSender<()>,
        overflow: Arc<AtomicBool>,
        failure: Arc<Mutex<Option<String>>>,
        raw_cancel: usize,
        raw_hwnd: usize,
        ready: mpsc::SyncSender<Result<(), String>>,
    ) {
        let cancel = HANDLE(raw_cancel as *mut _);
        let result = watch_loop(&root, &sender, &overflow, cancel, raw_hwnd, &ready);
        if let Err(error) = result {
            let _ = ready.send(Err(error.clone()));
            *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
        }
        notify(raw_hwnd);
    }

    unsafe fn watch_loop(
        root: &Path,
        sender: &mpsc::SyncSender<()>,
        overflow: &AtomicBool,
        cancel: HANDLE,
        raw_hwnd: usize,
        ready: &mpsc::SyncSender<Result<(), String>>,
    ) -> Result<(), String> {
        let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        let directory = OwnedHandle(
            CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(
                    windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0
                        | windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED.0,
                ),
                None,
            )
            .map_err(|error| format!("无法监听工作区 {}：{error}", root.display()))?,
        );
        let event = OwnedHandle(
            CreateEventW(None, true, false, windows::core::PCWSTR::null())
                .map_err(|error| format!("创建目录事件失败：{error}"))?,
        );
        let mut buffer = vec![0u64; 8192];
        let mut ready_pending = true;
        loop {
            ResetEvent(event.0).map_err(|error| format!("重置目录事件失败：{error}"))?;
            let mut overlapped = OVERLAPPED {
                hEvent: event.0,
                ..OVERLAPPED::default()
            };
            if let Err(error) = ReadDirectoryChangesW(
                directory.0,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                true,
                FILE_NOTIFY_CHANGE(
                    FILE_NOTIFY_CHANGE_FILE_NAME.0
                        | FILE_NOTIFY_CHANGE_DIR_NAME.0
                        | FILE_NOTIFY_CHANGE_LAST_WRITE.0
                        | FILE_NOTIFY_CHANGE_SIZE.0
                        | FILE_NOTIFY_CHANGE_CREATION.0,
                ),
                None,
                Some(&mut overlapped),
                None,
            ) {
                if error.code() != windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) {
                    return Err(format!("目录监听读取失败：{error}"));
                }
            }
            if ready_pending {
                ready
                    .send(Ok(()))
                    .map_err(|_| "目录监听启动结果无法交付".to_string())?;
                ready_pending = false;
            }
            let wait = WaitForMultipleObjects(&[cancel, event.0], false, INFINITE);
            match wait.0 {
                0 => {
                    let _ = CancelIoEx(directory.0, Some(&overlapped));
                    return Ok(());
                }
                1 => {
                    let mut bytes = 0u32;
                    GetOverlappedResult(directory.0, &overlapped, &mut bytes, false)
                        .map_err(|error| format!("目录监听完成失败：{error}"))?;
                    if bytes == 0 {
                        overflow.store(true, Ordering::Relaxed);
                    } else if sender.try_send(()).is_err() {
                        overflow.store(true, Ordering::Relaxed);
                    }
                    notify(raw_hwnd);
                }
                _ => return Err("目录监听等待失败".into()),
            }
        }
    }

    unsafe fn notify(raw_hwnd: usize) {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(windows::Win32::Foundation::HWND(raw_hwnd as *mut _)),
            crate::app::WM_PDC_TREE_READY,
            WPARAM(0),
            LPARAM(0),
        );
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::HWND;

        fn wait_until(mut predicate: impl FnMut() -> bool) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if predicate() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            predicate()
        }

        #[test]
        fn real_directory_create_rename_and_delete_are_observable() {
            let root = projectdocs_testutil::TempDir::new("shell/tree-watch", "changes");
            let mut watch = TreeWatch::start(root.path(), HWND(std::ptr::null_mut())).unwrap();
            let created = root.write("created.txt", b"new");
            assert!(wait_until(|| watch.changed()), "创建文件没有通知");
            let renamed = root.path().join("renamed.txt");
            std::fs::rename(&created, &renamed).unwrap();
            assert!(wait_until(|| watch.changed()), "重命名没有通知");
            std::fs::remove_file(renamed).unwrap();
            assert!(wait_until(|| watch.changed()), "删除没有通知");
            assert_eq!(watch.take_failure(), None);
            watch.stop();
            assert!(watch.is_finished());
        }

        #[test]
        fn a_full_notification_queue_turns_real_batch_writes_into_overflow() {
            let root = projectdocs_testutil::TempDir::new("shell/tree-watch", "overflow");
            let mut watch = TreeWatch::start(root.path(), HWND(std::ptr::null_mut())).unwrap();
            watch.fill_notification_queue();
            for index in 0..64 {
                root.write(&format!("batch-{index}.txt"), b"x");
            }
            assert!(wait_until(|| watch.take_overflow()), "满队列必须升级成溢出");
            assert!(watch.changed());
            watch.stop();
        }

        #[test]
        fn invalid_roots_fail_before_the_watcher_is_visible() {
            let root = projectdocs_testutil::TempDir::new("shell/tree-watch", "bad-root");
            let missing = root.path().join("missing");
            let Err(error) = TreeWatch::start(&missing, HWND(std::ptr::null_mut())) else {
                panic!("不存在的根必须拒绝启动");
            };
            assert!(error.contains("无法监听工作区"));

            let file = root.write("not-a-directory.txt", b"x");
            let Err(error) = TreeWatch::start(&file, HWND(std::ptr::null_mut())) else {
                panic!("普通文件不是可监听目录");
            };
            assert!(!error.is_empty());
        }
    }
}

#[cfg(windows)]
pub use imp::TreeWatch;
