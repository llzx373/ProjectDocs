//! **系统「另存为」对话框**（`GetSaveFileNameW`，`comdlg32`）与 `--save-as` 开关
//! （P6 / FR-2.8）。
//!
//! # 为什么必须放在**按键路径**上（这是本模块唯一重要的纪律）
//!
//! `GetSaveFileNameW` 会加载 `comdlg32`、建一个模态窗口、枚举文件系统、读注册表里的
//! 「最近位置」……实测 40–120 ms。把它放进启动路径会让「打开时间与文件大小无关」
//! 这条唯一卖点当场失效（T1 预算 60 ms 全被它吃掉）。
//!
//! 所以：
//!
//! - 本模块**只**被 `app::start_save_as`（`Ctrl+Shift+S`）与 `--save-as` 调用；
//! - `Document::open` / `run_window` 的任何一步都不引用本模块的符号；
//! - 单元测试**从不**真的弹对话框（那会挂住 CI）。[`pick`] 之外的一切都可单测，
//!   [`pick`] 只有一行 Win32 调用。
//!
//! # `--save-as <路径>`：为什么它不进 `--help`
//!
//! 它是一个**隐藏开关**，给截图验收与自动化用（需求原文）：
//!
//! - 它走**同一条保存路径**（`core::save::save_as`），所以验收演示的东西与用户
//!   按 `Ctrl+Shift+S` 之后选文件演示的是同一段代码；
//! - 它不弹对话框 —— 自动化里没有人能点掉一个模态窗口；
//! - 不进 `--help` 的理由与 `--quit-after-first-frame` / `--goto-line` 一致：
//!   面向用户的帮助只列**用户**该用的东西，否则每加一个内部开关就多一行噪声。
//!   （它仍然在 FEATURES 的「隐藏开关」表里，那才是开发者的入口。）
//!
//! # 对话框的语义：哪些由系统负责，哪些由我们负责
//!
//! | 情形 | 谁处理 | 怎么做 |
//! |---|---|---|
//! | 目标已存在 | **系统**（`OFN_OVERWRITEPROMPT`） | 系统弹「要替换它吗？」；用户点「否」→ 对话框不返回，**我们什么都看不到** |
//! | 用户点「取消」 | 系统 | `GetSaveFileNameW` 返回 `FALSE`，`commdlg` 的扩展错误是 `0xFFFF`（「用户取消」而不是「出错」） |
//! | 只读位置 / 无权限 | **系统**（`OFN_NOREADONLYRETURN`） | 对话框自己弹「你不能保存在这个位置」，不返回 |
//! | 覆盖一个**只读属性**的文件 | **我们** | `save_as` 的原子替换会失败，状态栏报「原子替换失败（可能是权限不足、文件只读…）」 |
//!
//! 「取消 → 什么都不做」是需求原文：「另存为时若目标已存在且用户取消 → 什么都不做，
//! 文档仍 dirty」。它在代码里就是 [`Outcome::Cancelled`] 那条分支 —— `app` 收到它
//! **不碰文档**。

use std::path::PathBuf;

/// 一次对话框交互的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 用户选了一个路径（**可能已存在** —— 覆盖确认已经由系统做过）。
    Picked(PathBuf),
    /// 用户按了取消 / 关了对话框。**调用方什么都不做**。
    Cancelled,
}

/// 初始文件名：原名 + `.txt`？—— **不加后缀**。
///
/// 需求没有要求「另存为改扩展名」，而系统对话框的行为是「用户输入的名字原样返回，
/// 只有**没有扩展名**时才加 `lpstrDefExt`」。所以这里把当前文件名预填进去，
/// 用户改不改都行；`lpstrDefExt` 传 `None`（不加默认扩展名），因为给文本编辑器
/// 假定一个 `.txt` 会在「另存一个 `.rs`」时把名字变成 `a.rs.txt`。
pub fn initial_name(current: &std::path::Path) -> String {
    current
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名.txt".to_string())
}

/// **E06**：对话框的初始目录 = 当前文件所在目录。
pub fn initial_dir(current: &std::path::Path) -> Option<PathBuf> {
    current.parent().map(|p| p.to_path_buf())
}

/// **E06**：默认扩展名 = 当前文件的扩展名（不含点）；没有扩展名时不加。
///
/// 只在用户**完全没输扩展名**时由系统追加，所以不会把 `a.rs` 变成 `a.rs.txt`。
pub fn default_ext(current: &std::path::Path) -> Option<String> {
    current
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .filter(|e| !e.is_empty())
}

/// 对话框标题（简体中文，含当前文件名 —— 用户同时开着多个窗口时能认出来）。
pub fn title_for(current: &std::path::Path) -> String {
    format!("另存为 — {}", initial_name(current))
}

/// 过滤器串（`GetSaveFileNameW` 要的**双 NUL 结尾**格式）。
///
/// 格式是 `显示名\0模式\0显示名\0模式\0\0`。第一项是「所有文件」，因为这是一个
/// 文本编辑器（它可以打开 `.bin`，也该能保存成任何名字）。
pub fn filter_spec() -> Vec<u16> {
    let mut v: Vec<u16> = Vec::with_capacity(96);
    for part in [
        "所有文件",
        "*.*",
        "文本文件",
        "*.txt;*.md;*.rs;*.toml;*.json;*.log",
    ] {
        v.extend(part.encode_utf16());
        v.push(0);
    }
    // 双 NUL 结尾。
    v.push(0);
    v
}

/// **切片 E2**：导出会话用同一个「另存为」对话框，标题与初始文件名不同。
///
/// 返回 `None` = 用户取消（与 [`Outcome::Cancelled`] 同义）。
#[cfg(windows)]
pub fn pick_session(
    owner: windows::Win32::Foundation::HWND,
    root: &std::path::Path,
) -> Option<PathBuf> {
    let initial = root.join("ProjectDocs 会话.txt");
    match pick_with(
        owner,
        "导出会话 — ProjectDocs 会话文本",
        &initial,
        &filter_spec(),
    ) {
        Outcome::Picked(path) => Some(path),
        Outcome::Cancelled => None,
    }
}

/// **切片 F3**：「导出当前主题」用同一个系统对话框，过滤器优先 `.json/.jsonc`。
///
/// 文件名取导入时的 `name`（没有则是 `ProjectDocs <底稿主题>`），扩展名 `.json`；
/// 用户仍可改成任何名字 —— 系统只会在**没有扩展名**时补 `.json`。
#[cfg(windows)]
pub fn pick_theme(
    owner: windows::Win32::Foundation::HWND,
    root: &std::path::Path,
    name: &str,
) -> Option<PathBuf> {
    let initial = root.join(format!("{}.json", safe_file_name(name)));
    match pick_with(
        owner,
        "导出当前主题 — VS Code tokenColors JSON",
        &initial,
        &filter_spec_theme(),
    ) {
        Outcome::Picked(path) => Some(path),
        Outcome::Cancelled => None,
    }
}

/// 把主题名变成可用的文件名：去掉 Windows 非法字符，空白折成 `-`。
fn safe_file_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        let ch = match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            ch if ch.is_control() => '-',
            ch if ch.is_whitespace() => '-',
            ch => ch,
        };
        out.push(ch);
    }
    let out = out.trim_matches('-').trim_matches('.');
    if out.is_empty() {
        "ProjectDocs-theme".to_string()
    } else {
        out.chars().take(80).collect()
    }
}

/// **切片 F3**：主题导出的过滤器串（与 [`filter_spec`] 同一个双 NUL 格式）。
#[cfg(windows)]
pub fn filter_spec_theme() -> Vec<u16> {
    let mut v: Vec<u16> = Vec::with_capacity(96);
    for part in ["主题 JSON", "*.json;*.jsonc", "所有文件", "*.*"] {
        v.extend(part.encode_utf16());
        v.push(0);
    }
    v.push(0);
    v
}

/// 打开系统「另存为」对话框，返回用户选的路径。
///
/// **只有**这一条路径会真的弹窗口，所以它也是本模块唯一带 `unsafe` 的地方。
///
/// # 为什么 `OFN_NOCHANGEDIR` 是必须的
///
/// 不加它，对话框会把**进程的当前目录**改成用户选的目录。而本程序的测试与基准
/// 都依赖「当前目录 = 用户调用时那个目录」（`benchdata\s1g.bin` 之类的相对路径）。
/// 一次另存为之后，下一次启动的相对路径就全错了 —— 这类故障极难查。
///
/// # 为什么 `OFN_PATHMUSTEXIST` 加、`OFN_FILEMUSTEXIST` 不加
///
/// 另存为的**目标文件**通常还不存在（这正是它存在的意义），但**目录**必须存在
/// （否则 `save_as` 会在「创建临时文件」一步失败）。让对话框先拦住这件事，
/// 比让用户看到一个「保存失败」好。
#[cfg(windows)]
pub fn pick(owner: windows::Win32::Foundation::HWND, current: &std::path::Path) -> Outcome {
    pick_with(owner, &title_for(current), current, &filter_spec())
}

/// **切片 E2 / F3**：把「标题」抽出来之后，[`pick`] / [`pick_session`] /
/// [`pick_theme`] 共用的一段。`filter` 由调用方给（普通保存 / 会话 / 主题各一组）。
#[cfg(windows)]
fn pick_with(
    owner: windows::Win32::Foundation::HWND,
    title: &str,
    current: &std::path::Path,
    filter_spec: &[u16],
) -> Outcome {
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_EXPLORER, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_NOREADONLYRETURN,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let title = HSTRING::from(title);
    let filter = filter_spec.to_vec();
    // **E06**：初始目录与默认扩展名（字符串必须在 OPENFILENAMEW 存活期间有效）。
    let dir_h = initial_dir(current).map(|p| HSTRING::from(p.to_string_lossy().as_ref()));
    let ext_h = default_ext(current).map(HSTRING::from);
    let mut buf = vec![0u16; 1024];
    let name: Vec<u16> = initial_name(current).encode_utf16().collect();
    for (dst, src) in buf.iter_mut().zip(name.iter()) {
        *dst = *src;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrInitialDir: dir_h
            .as_ref()
            .map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr())),
        lpstrDefExt: ext_h
            .as_ref()
            .map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr())),
        // `Flags` 的每一项都对应上表的一行；这里逐个写清理由，别让下一个人以为可以随手加：
        // - `OFN_OVERWRITEPROMPT`：目标已存在 → 系统问「要替换吗？」
        // - `OFN_PATHMUSTEXIST`：目录必须存在（见上面的文档）
        // - `OFN_NOREADONLYRETURN`：只读位置由系统拦住，不把一个注定失败的路径交给我们
        // - `OFN_HIDEREADONLY`：不显示「以只读方式打开」那个复选框（编辑器的另存为没有这个语义）
        // - `OFN_NOCHANGEDIR`：不许改进程当前目录（理由见上面的文档）
        // - `OFN_EXPLORER`：用资源管理器风格（新式对话框；不加会退化成 Win9x 的样子）
        Flags: OFN_OVERWRITEPROMPT
            | OFN_PATHMUSTEXIST
            | OFN_NOREADONLYRETURN
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR
            | OFN_EXPLORER,
        ..Default::default()
    };
    // SAFETY: `ofn` 是栈上结构，它的字符串指针都指向本函数内仍然存活的缓冲区
    // （`title` / `filter` / `buf`）；`lStructSize` 由 `size_of` 给出；
    // 返回 FALSE 时表示「取消」或「出错」，两种都按「什么都不做」处理。
    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if !ok.as_bool() {
        return Outcome::Cancelled;
    }
    // 系统把用户选的**完整路径**写回了 `buf`（以 NUL 结尾）。
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]);
    if text.is_empty() {
        return Outcome::Cancelled;
    }
    Outcome::Picked(PathBuf::from(text))
}

/// 非 Windows：没有系统对话框（NFR-5.4 的存根）。
#[cfg(not(windows))]
pub fn pick(_owner: usize, _current: &std::path::Path) -> Outcome {
    Outcome::Cancelled
}

/// **切片 E2**：非 Windows 的会话导出同样没有系统对话框。
#[cfg(not(windows))]
pub fn pick_session(_owner: usize, _root: &std::path::Path) -> Option<PathBuf> {
    None
}

/// **切片 F3**：非 Windows 的主题导出同样没有系统对话框。
#[cfg(not(windows))]
pub fn pick_theme(_owner: usize, _root: &std::path::Path, _name: &str) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_defaults_to_current_dir_and_extension() {
        // **E06**：初始目录是当前文件目录；默认扩展名跟随当前文件。
        let p = std::path::Path::new(r"F:\work\notes\a.rs");
        assert_eq!(initial_dir(p), Some(std::path::PathBuf::from(r"F:\work\notes")));
        assert_eq!(default_ext(p).as_deref(), Some("rs"));
        assert_eq!(default_ext(std::path::Path::new("README")), None);
        assert_eq!(initial_dir(std::path::Path::new("a.txt")), Some(std::path::PathBuf::new()));
    }

    #[test]
    fn initial_name_keeps_the_current_file_name() {
        // 预填「当前文件名」而不是完整路径：对话框自己会切到当前目录，
        // 而把完整路径塞进文件名框会让 Windows 在名字里出现非法字符。
        assert_eq!(initial_name(std::path::Path::new(r"F:\a\b\report.txt")), "report.txt");
        assert_eq!(initial_name(std::path::Path::new("x.md")), "x.md");
        // 没有文件名（例如路径以 `\` 结尾）：给一个可编辑的默认值，而不是空框。
        assert_eq!(initial_name(std::path::Path::new("F:\\")), "未命名.txt");
    }

    #[test]
    fn filter_is_double_nul_terminated() {
        // `GetSaveFileNameW` 的过滤器是「双 NUL 结尾」的交替串；少一个 NUL 会让
        // 对话框把后面的栈内容当过滤器读（真踩过：弹出来是乱码）。
        let f = filter_spec();
        assert!(f.len() > 8);
        assert_eq!(&f[f.len() - 2..], &[0, 0], "必须以两个 NUL 结尾");
        // 每一项（显示名 / 模式）都以 NUL 结束。
        let parts: Vec<&[u16]> = f[..f.len() - 1].split(|c| *c == 0).collect();
        assert!(parts.len() >= 4, "至少两组 显示名+模式");
        let shown = String::from_utf16(&parts[0]).unwrap();
        assert_eq!(shown, "所有文件", "第一项必须是所有文件（编辑器什么都能存）");
        let pattern = String::from_utf16(&parts[1]).unwrap();
        assert_eq!(pattern, "*.*");
    }

    #[test]
    fn title_contains_the_file_name() {
        let t = title_for(std::path::Path::new(r"F:\x\notes.md"));
        assert!(t.starts_with("另存为"), "{t}");
        assert!(t.contains("notes.md"), "标题里要有文件名：{t}");
    }

    #[cfg(windows)]
    #[test]
    fn theme_filter_and_file_name_are_safe() {
        // **切片 F3**：主题导出复用同一个系统对话框，但过滤器与文件名不同。
        let f = filter_spec_theme();
        assert_eq!(&f[f.len() - 2..], &[0, 0], "必须以两个 NUL 结尾");
        let parts: Vec<&[u16]> = f[..f.len() - 1].split(|c| *c == 0).collect();
        assert_eq!(String::from_utf16(&parts[0]).unwrap(), "主题 JSON");
        assert!(String::from_utf16(&parts[1])
            .unwrap()
            .contains("*.json"));
        // 主题名里的 Windows 非法字符与空白都折成 `-`；空名字有兜底。
        assert_eq!(safe_file_name("Pixel \"Test\"/A"), "Pixel--Test--A");
        assert_eq!(safe_file_name("..."), "ProjectDocs-theme");
        assert!(safe_file_name(&"x".repeat(200)).chars().count() <= 80);
    }

    #[test]
    fn cancelled_means_do_nothing() {
        // 这条是需求原文的可执行形式：「另存为时若目标已存在且用户取消 →
        // 什么都不做，文档仍 dirty」。
        //
        // `Outcome` 只有两个变体，`Cancelled` **不带路径** —— 于是「用户取消」这件事
        // 在**类型**上就没有可写入的路径，调用方不可能把它当成一次保存。
        // 这个测试**不调用** `pick`：在 Windows 上它会真的弹一个模态窗口，
        // 而一个挂住的对话框会让 `cargo test` 永远停在这里。
        let cancelled = Outcome::Cancelled;
        match cancelled {
            Outcome::Cancelled => {}
            Outcome::Picked(_) => panic!("Cancelled 不该带路径"),
        }
        // `Picked` 必须带路径（否则「选到了」就没有信息）。
        let picked = Outcome::Picked(PathBuf::from("x.txt"));
        assert_eq!(picked, Outcome::Picked(PathBuf::from("x.txt")));
        assert_ne!(picked, Outcome::Cancelled);
    }
}
