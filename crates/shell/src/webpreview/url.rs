//! **`pdc://` 协议与链接解析**（纯逻辑，零 Win32、零 IO）。
//!
//! # 一、两种形态，一个换算点
//!
//! `wry` 在 Windows 上把非标准协议改写成 `http://<scheme>.<host>/…`（WebView2 的
//! workaround），处理器拿回来的又是原形。于是本模块把两件事分开：
//!
//! | 形态 | 例子 | 谁产生 / 谁消费 |
//! |---|---|---|
//! | **规范形** | `pdc://file/C%3A/work/a%20b.png` | [`url_for_path`] 产生；[`request_path`] 解析 |
//! | **页面形** | `http://pdc.file/C%3A/work/a%20b.png` | [`page_url`] 产生；写进 HTML 的 `src` / `href` |
//!
//! [`page_url`] 是**唯一**的「规范形 → 页面形」换算点，[`request_path`] 是唯一的
//! 反向换算点。两边都接受对方的前缀（处理器收到的字符串取决于 wry 的 workaround
//! 有没有生效），但判据只有一份。
//!
//! # 二、链接判据：白名单 + 根内 + 拒绝 `..`
//!
//! [`resolve`] 把 Markdown 里的一个目标解析成 [`Target`]。判定顺序是**先定性、
//! 后定址**：
//!
//! ```text
//! ① 空串 / 只有片段            → Anchor（页内锚点）
//! ② 有 scheme                  → http(s) / mailto = External（先确认再交给系统浏览器）
//!                                file: / javascript: / data: / 其它 = Blocked
//! ③ 没有 scheme                → 相对 / 绝对路径，按文档目录解析
//! ④ 含 `..` 或 UNC             → Blocked（**解码之后**再判，`%2e%2e` 也拦）
//! ⑤ 不在工作区任一根内         → Blocked
//! ⑥ 否则                       → Local（附上页面形 URL）
//! ```
//!
//! # 三、为什么 `..` 要被拒绝，而不是「解析后夹回根内」
//!
//! 夹回去意味着 `../../../../C:/Windows/win.ini` 会被**静默**修正成一个别的路径，
//! 用户看到的是「点了没反应」而日志里没有任何东西。拒绝是可解释的：状态栏说
//! 「工作区外 / 含 `..`」，用户知道链接为什么打不开。ADR §2.3 也是这么写的
//! （「越界返回 403」）。
//!
//! # 红法
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「`..` 能穿越」 | 删掉 [`resolve`] 里 `has_parent_component` 那一行 |
//! | 「工作区外能读」 | 把 [`is_within_roots`] 改成 `true` |
//! | 「`javascript:` 变成 href」 | 把 [`classify_scheme`] 里 `javascript` 返回 `External` |
//! | 「页面形与规范形对不上」 | 改 [`page_url`] 的前缀但不改 [`request_path`] |

use std::path::{Component, Path, PathBuf};

/// 自定义协议的前缀（规范形）。
pub const CANONICAL_PREFIX: &str = "pdc://file/";

/// 页面形的前缀（Windows；`wry` 的 `http` 方案）。
pub const PAGE_PREFIX: &str = "http://pdc.file/";

/// 一个链接目标解析之后是什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// 页内锚点（`#foo`）。
    Anchor(String),
    /// 工作区根内的本地文件（`url` 可以直接写进 HTML 属性）。
    Local {
        /// 规范化后的绝对路径。
        path: PathBuf,
        /// 页面形 URL。
        url: String,
    },
    /// 外部链接（`http` / `https` / `mailto`）—— 先确认再交给系统浏览器。
    External(String),
    /// 拒绝（给状态栏用的原因）。
    Blocked(&'static str),
}

impl Target {
    /// 页面里可用的 URL（`Local` 之外是 `None`）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn url(&self) -> Option<&str> {
        match self {
            Target::Local { url, .. } => Some(url),
            _ => None,
        }
    }
}

/// 把 Markdown 里的一个目标解析成 [`Target`]。
///
/// `doc_dir` 是**当前文档所在的目录**（用于相对路径）；`roots` 是工作区根列表
/// （多根时任一根都算「根内」）。两者都不读盘 —— 只做字符串与路径运算。
pub fn resolve(doc_dir: Option<&Path>, raw: &str, roots: &[PathBuf]) -> Target {
    let raw = raw.trim();
    if raw.is_empty() {
        return Target::Blocked("空链接");
    }
    // ① 纯锚点。
    if let Some(fragment) = raw.strip_prefix('#') {
        return Target::Anchor(fragment.to_string());
    }
    // ② scheme。
    if let Some(scheme) = scheme_of(raw) {
        return match classify_scheme(scheme) {
            SchemeClass::External => Target::External(raw.to_string()),
            SchemeClass::Blocked(reason) => Target::Blocked(reason),
            SchemeClass::Local => Target::Blocked("预览页不接受 pdc:// 链接"),
        };
    }
    // ③ 去掉 query / fragment（页内锚点在本地文件里没有意义，忽略）。
    let path_part = raw.split(['?', '#']).next().unwrap_or(raw);
    if path_part.is_empty() {
        return Target::Blocked("空链接");
    }
    let decoded = percent_decode(path_part);
    if decoded.contains('\0') {
        return Target::Blocked("路径里不允许 NUL");
    }
    // ④ UNC / 父目录。
    if decoded.starts_with("//") || decoded.starts_with(r"\\") {
        return Target::Blocked("不允许 UNC 路径");
    }
    if has_parent_component(&decoded) {
        return Target::Blocked("链接里不允许 `..`");
    }
    // ⑤ 相对 vs 绝对。
    let as_path = strip_file_scheme_slash(&decoded);
    let candidate = PathBuf::from(&as_path);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        let Some(dir) = doc_dir else {
            return Target::Blocked("相对链接没有可用的基准目录");
        };
        dir.join(candidate)
    };
    let Some(normalized) = normalize(&joined) else {
        return Target::Blocked("路径无法规范化");
    };
    // ⑥ 根内。
    if !is_within_roots(&normalized, roots) {
        return Target::Blocked("目标不在工作区任何根内");
    }
    Target::Local {
        url: page_url(&url_for_path(&normalized)),
        path: normalized,
    }
}

/// 把**绝对路径**编码成规范形 URL。
pub fn url_for_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(CANONICAL_PREFIX.len() + text.len());
    out.push_str(CANONICAL_PREFIX);
    for byte in text.bytes() {
        if is_url_safe(byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

/// 规范形 → 页面形（Windows 上 `wry` 只认 `http://pdc.<host>/…`）。
pub fn page_url(canonical: &str) -> String {
    match canonical.strip_prefix("pdc://") {
        Some(rest) => format!("http://pdc.{rest}"),
        None => canonical.to_string(),
    }
}

/// **切片 G3**：把一个标题锚点编码成 URL **fragment**（`#` 之后那一段）。
///
/// # 为什么不在调用点直接拼
///
/// 锚点来自 Markdown 的 `#安装步骤` 一类的文字，可能是中文 / 空格。WebView 的
/// `load_url` 要一个合法的 URL；把原始文字直接接在 `#` 后面，重定向到
/// `pdc://` 处理器时会被二次解码或截断。编码规则与 [`url_for_path`] 同一张
/// 白名单（ASCII 字母数字与 `-._~`），其余百分号编码 —— 于是「写进 URL 的」
/// 与「页面里的 `id`」之间只差一次标准百分号解码。
pub fn encode_fragment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

/// 页面形 / 规范形 → 绝对路径（自定义协议处理器用）。
///
/// 返回 `Err` 的三种情况：不是本协议的 URL、路径里有 `..`、百分号编码坏掉。
pub fn request_path(uri: &str) -> Result<PathBuf, &'static str> {
    let Some(rest) = strip_any_prefix(uri) else {
        return Err("不是预览协议地址");
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let decoded = percent_decode(rest);
    if decoded.contains('\0') {
        return Err("路径里含 NUL");
    }
    if has_parent_component(&decoded) {
        return Err("路径里含 `..`");
    }
    if decoded.starts_with("//") || decoded.starts_with(r"\\") {
        return Err("不允许 UNC 路径");
    }
    let path = PathBuf::from(strip_file_scheme_slash(&decoded));
    if !path.is_absolute() {
        return Err("协议地址里的路径必须是绝对路径");
    }
    Ok(path)
}

/// `path` 是否在 `root` 之内（**大小写不敏感**、按路径分隔符边界比较）。
///
/// `C:\work2` **不**在 `C:\work` 之内 —— 边界必须落在分隔符上，否则「前缀相同」
/// 会让旁边的目录也被判成根内。
pub fn is_within(path: &Path, root: &Path) -> bool {
    let mut r = key(root);
    if r.is_empty() {
        return false;
    }
    if !r.ends_with('/') {
        r.push('/');
    }
    let p = key(path);
    p.len() > r.len() && p.starts_with(&r)
}

/// `path` 是否在工作区**任一根**之内。
pub fn is_within_roots(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| is_within(path, root))
}

/// 扩展名 → MIME（只认预览会用到的那几种；其余按二进制）。
pub fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

// ── 内部 ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemeClass {
    External,
    Blocked(&'static str),
    Local,
}

fn classify_scheme(scheme: &str) -> SchemeClass {
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" | "mailto" => SchemeClass::External,
        "file" => SchemeClass::Blocked("file:// 链接不允许"),
        "javascript" | "vbscript" => SchemeClass::Blocked("脚本链接不允许"),
        "data" => SchemeClass::Blocked("内联数据链接不允许"),
        "pdc" => SchemeClass::Local,
        _ => SchemeClass::Blocked("不支持的协议"),
    }
}

/// 取一个字符串的 `scheme:` 前缀（`C:` 这类单字母盘符不算 scheme）。
fn scheme_of(text: &str) -> Option<&str> {
    let colon = text.find(':')?;
    // 冒号之后若紧跟 `/` / `\` 或另一个 `:`，那更像盘符（`C:/x`、`C::`）。
    let head = &text[..colon];
    if head.len() < 2 {
        return None;
    }
    let mut chars = head.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    // `C:\x` / `C:/x` 是盘符，不是 scheme。
    let after = &text[colon + 1..];
    if head.len() == 1 && (after.starts_with('\\') || after.starts_with('/')) {
        return None;
    }
    Some(head)
}

fn is_url_safe(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':')
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

/// 百分号解码（坏的 `%` 原样保留；非 UTF-8 用替换字符）。
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 去掉 `file:` 的三种写法里可能带的前导斜杠（`/C:/x` → `C:/x`）。
fn strip_file_scheme_slash(text: &str) -> String {
    let bytes = text.as_bytes();
    if bytes.len() >= 3
        && (bytes[0] == b'/' || bytes[0] == b'\\')
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        return text[1..].to_string();
    }
    text.to_string()
}

/// 路径里有没有 `..` 组件（**先解码、再判**）。
fn has_parent_component(text: &str) -> bool {
    text.replace('\\', "/")
        .split('/')
        .any(|segment| segment == "..")
}

/// 词法规范化（不读盘）：去掉 `.`、合并分隔符，保留盘符与根。
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn strip_any_prefix(uri: &str) -> Option<&str> {
    for prefix in [CANONICAL_PREFIX, PAGE_PREFIX, "https://pdc.file/"] {
        if let Some(rest) = uri.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

/// 比较用的键：分隔符统一成 `/`、**小写**（Windows 路径大小写不敏感）。
fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from(r"C:\work"), PathBuf::from(r"D:\docs")]
    }

    fn doc_dir() -> PathBuf {
        PathBuf::from(r"C:\work\guide")
    }

    #[test]
    fn a_relative_link_inside_the_root_becomes_a_pdc_url() {
        let target = resolve(Some(&doc_dir()), "images/a.png", &roots());
        match target {
            Target::Local { path, url } => {
                assert_eq!(path, PathBuf::from(r"C:\work\guide\images\a.png"));
                assert!(url.starts_with("http://pdc.file/"), "{url}");
                assert!(url.contains("C:/work/guide/images/a.png"), "{url}");
            }
            other => panic!("应该是 Local，实际 {other:?}"),
        }
    }

    #[test]
    fn a_link_in_another_root_is_allowed() {
        let target = resolve(Some(&doc_dir()), r"D:\docs\b.md", &roots());
        assert!(matches!(target, Target::Local { .. }), "{target:?}");
    }

    #[test]
    fn a_link_outside_every_root_is_blocked() {
        let target = resolve(Some(&doc_dir()), r"..\..\Windows\win.ini", &roots());
        assert_eq!(target, Target::Blocked("链接里不允许 `..`"));
        let outside = resolve(Some(&doc_dir()), r"E:\secret.txt", &roots());
        assert_eq!(outside, Target::Blocked("目标不在工作区任何根内"));
    }

    #[test]
    fn encoded_traversal_is_blocked_after_decoding() {
        let target = resolve(Some(&doc_dir()), r"..%2f..%2fWindows%2fwin.ini", &roots());
        assert_eq!(target, Target::Blocked("链接里不允许 `..`"));
        let mixed = resolve(Some(&doc_dir()), r"foo\..\..\Windows\x", &roots());
        assert_eq!(mixed, Target::Blocked("链接里不允许 `..`"));
    }

    #[test]
    fn unc_paths_are_blocked() {
        assert_eq!(
            resolve(Some(&doc_dir()), r"\\server\share\x.png", &roots()),
            Target::Blocked("不允许 UNC 路径")
        );
    }

    #[test]
    fn dangerous_schemes_are_never_extended_into_the_page() {
        assert_eq!(
            resolve(Some(&doc_dir()), "javascript:alert(1)", &roots()),
            Target::Blocked("脚本链接不允许")
        );
        assert_eq!(
            resolve(Some(&doc_dir()), "data:text/html,<script>x</script>", &roots()),
            Target::Blocked("内联数据链接不允许")
        );
        assert_eq!(
            resolve(Some(&doc_dir()), "file:///C:/Windows/win.ini", &roots()),
            Target::Blocked("file:// 链接不允许")
        );
        assert_eq!(
            resolve(Some(&doc_dir()), "ftp://example.com/a", &roots()),
            Target::Blocked("不支持的协议")
        );
    }

    #[test]
    fn remote_links_are_external_not_local() {
        assert_eq!(
            resolve(Some(&doc_dir()), "https://example.com/x", &roots()),
            Target::External("https://example.com/x".into())
        );
        assert_eq!(
            resolve(Some(&doc_dir()), "mailto:a@b.c", &roots()),
            Target::External("mailto:a@b.c".into())
        );
    }

    #[test]
    fn anchors_stay_anchors() {
        assert_eq!(
            resolve(Some(&doc_dir()), "#install", &roots()),
            Target::Anchor("install".into())
        );
    }

    #[test]
    fn percent_encoded_chinese_paths_round_trip() {
        let target = resolve(Some(&doc_dir()), "%E4%B8%AD%E6%96%87/a.png", &roots());
        let Target::Local { path, url } = target else {
            panic!("应该解析成 Local");
        };
        assert_eq!(path, PathBuf::from(r"C:\work\guide\中文\a.png"));
        let request = request_path(&url).expect("页面形 URL 必须能解析回来");
        assert_eq!(request, path);
        let canonical = url_for_path(&path);
        assert_eq!(request_path(&canonical).unwrap(), path);
    }

    #[test]
    fn page_url_and_request_path_are_inverse_on_the_same_prefix() {
        let canonical = r"pdc://file/C%3A/work/a%20b.png";
        let page = page_url(canonical);
        assert_eq!(page, r"http://pdc.file/C%3A/work/a%20b.png");
        assert_eq!(
            request_path(&page).unwrap(),
            PathBuf::from(r"C:\work\a b.png")
        );
        assert_eq!(
            request_path(canonical).unwrap(),
            PathBuf::from(r"C:\work\a b.png")
        );
        assert_eq!(request_path("https://example.com/a.png"), Err("不是预览协议地址"));
    }

    #[test]
    fn request_path_rejects_traversal_and_relative_paths() {
        assert_eq!(
            request_path("pdc://file/C%3A/work/%2e%2e/secret.txt"),
            Err("路径里含 `..`")
        );
        assert_eq!(request_path("pdc://file/relative/x.txt"), Err("协议地址里的路径必须是绝对路径"));
    }

    #[test]
    fn workspace_prefix_matching_stops_at_a_separator() {
        assert!(is_within(Path::new(r"C:\work\a.md"), Path::new(r"C:\work")));
        assert!(is_within(Path::new(r"c:\WORK\a.md"), Path::new(r"C:\work")), "大小写不敏感");
        assert!(!is_within(Path::new(r"C:\work2\a.md"), Path::new(r"C:\work")), "前缀相同但不是子目录");
        assert!(!is_within(Path::new(r"C:\work"), Path::new(r"C:\work")), "根本身不是文件");
        assert!(is_within_roots(Path::new(r"D:\docs\x"), &roots()));
        assert!(!is_within_roots(Path::new(r"E:\x"), &roots()));
    }

    #[test]
    fn content_types_cover_the_preview_surface() {
        assert_eq!(content_type(Path::new("a.PNG")), "image/png");
        assert_eq!(content_type(Path::new("a.html")), "text/html; charset=utf-8");
        assert_eq!(content_type(Path::new("a.bin")), "application/octet-stream");
    }

    #[test]
    fn fragments_are_percent_encoded_for_the_page_url() {
        assert_eq!(encode_fragment("install"), "install");
        assert_eq!(encode_fragment("a b"), "a%20b");
        assert_eq!(
            encode_fragment("安装步骤"),
            "%E5%AE%89%E8%A3%85%E6%AD%A5%E9%AA%A4"
        );
        // 与 `percent_decode` 互逆（页面里的 id 就是解码后的文本）。
        assert_eq!(
            percent_decode(&encode_fragment("安装 步骤-1")),
            "安装 步骤-1"
        );
        // `#` 自己不能出现在 fragment 里。
        assert_eq!(encode_fragment("a#b"), "a%23b");
    }

    #[test]
    fn bad_percent_sequences_do_not_panic() {
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%E4%B8%AD"), "中");
    }
}
