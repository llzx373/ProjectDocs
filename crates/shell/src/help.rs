pub const USER_MANUAL_URL: &str =
    "https://github.com/llzx373/ProjectDocs/blob/main/docs/USER-MANUAL.md";
pub const KEYBOARD_SHORTCUTS_URL: &str =
    "https://github.com/llzx373/ProjectDocs/blob/main/docs/USER-MANUAL.md#12-快捷键总表";

pub fn about_message() -> String {
    format!(
        "ProjectDocs {}\n\n面向 Windows 的原生大文件阅读器与文本编辑器。\n\n平台：Windows 10/11 x64\n许可：MIT OR Apache-2.0\n项目主页：https://github.com/llzx373/ProjectDocs",
        crate::cli::VERSION
    )
}

#[cfg(windows)]
pub fn show_about(owner: windows::Win32::Foundation::HWND) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

    let message: Vec<u16> = about_message()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = "关于 ProjectDocs"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _pause = crate::crash::pause_watchdog();
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_links_point_to_the_manual_and_its_shortcut_section() {
        assert!(USER_MANUAL_URL.ends_with("/docs/USER-MANUAL.md"));
        assert!(KEYBOARD_SHORTCUTS_URL.starts_with(USER_MANUAL_URL));
        assert!(KEYBOARD_SHORTCUTS_URL.ends_with("#12-快捷键总表"));
    }

    #[test]
    fn about_uses_the_compiled_package_version() {
        let message = about_message();
        assert!(message.contains(&format!("ProjectDocs {}", crate::cli::VERSION)));
        assert!(message.contains("Windows 10/11 x64"));
        assert!(message.contains("MIT OR Apache-2.0"));
    }
}
