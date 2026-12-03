//! **切片 G3（ROADMAP §4.7）**：纯预览页的**导航栈与模式状态**（纯逻辑，零 Win32、零 IO）。
//!
//! # 一句话
//!
//! 「只显示渲染结果的预览页，前进 / 后退只走本地导航栈」这件事里，**能写错的部分**
//! 全在这里：链接目标怎么分类、什么时候压栈、什么时候只换锚点、栈的上界与位置、
//! 标题栏那一行写什么。`app.rs` 只做三件接线：读字节、把标题塞给绘制镜像、
//! 在导航发生时重建 WebView / 自绘预览。
//!
//! # 一、一个链接会被分成哪几种
//!
//! 判据**不是**另写一套：路径与 scheme 的分类全部交给
//! [`crate::webpreview::url::resolve`]（与 HTML 生成、`pdc://` 协议处理器同一个函数）。
//! 本模块只多做两件事：**取 fragment** 与**按扩展名判文档类型**。
//!
//! | 输入 | [`LinkAction`] | 纯预览页的动作 |
//! |---|---|---|
//! | `b.md` / `b.html`（工作区根内） | `Document` | 压栈并渲染目标 |
//! | `#安装` | `Anchor` | **不压栈**，只换当前页的锚点 |
//! | `https://…` / `mailto:…` | `External` | 交给 `app` 的「两次确认」 |
//! | `javascript:` / `file://` / `../x` / 越界 | `Refused` | 拒绝，理由进标题 |
//! | `a.png` / `a.zip` 等 | `Unpreviewable` | 拒绝（纯预览页只显示 Markdown / HTML） |
//!
//! # 二、栈的规则（五条，逐条有测试）
//!
//! | 规则 | 为什么 |
//! |---|---|
//! | 同路径 = **换锚点**，不压栈 | 点 `#节` 只是同一页的滚动，压栈会让「后退」变成原地踏步 |
//! | 压栈会**丢掉前进尾巴** | 与所有浏览器的行为一致；否则「后退两次再点链接」会让前进栈说谎 |
//! | 上界 [`MAX_DEPTH`]（32） | 链接可以成环（A → B → A → …）；无上界就是一个内存泄漏 |
//! | 到上界时丢**最旧**的一条 | 最近的阅读路径比很久以前的那一页更有用 |
//! | 位置恒定可见（`2/5`） | 「后退到哪儿」必须有一个数字，否则用户只能靠试 |
//!
//! # 三、与编辑器状态的关系：**一条都不碰**
//!
//! 纯预览页不改文档、不进会话、不产生脏状态。`Session` 只记「进入前的正文视口
//! （[`SavedView`]）」用于退出时核对；它不持有 `Document`、不写 `Buffer`、不碰
//! `dirty`。于是「退出后回到原来的标签 / 光标 / 滚动」在结构上成立 ——
//! 没有任何一条路径能改它们。
//!
//! # 红法（怎么才会红）
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「锚点也压栈」 | 把 [`Session::navigate`] 里 `Target::Anchor` 的分支改成 `push` |
//! | 「后退不清前进尾巴」 | 删掉 [`Stack::push`] 里的 `truncate` |
//! | 「栈没有上界」 | 删掉 [`Stack::push`] 里的 `MAX_DEPTH` 判断 |
//! | 「越界 / `file://` 能进栈」 | 把 [`link_action`] 的 `Target::Blocked` 分支改成 `Document` |
//! | 「非 Markdown/HTML 也能进」 | 删掉 [`doc_kind`] 的扩展名判断，改成 `Some(Markdown)` |
//! | 「标题不显示回退原因」 | 删掉 [`Session::header`] 里的 `reason` 段 |

use std::path::{Path, PathBuf};

use super::policy::{DocKind, Mode, Reason};
use super::url::{self, Target};

/// 导航栈的深度上界（超过之后丢最旧的一条）。
pub const MAX_DEPTH: usize = 32;

/// 栈里的一页。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 文档的绝对路径。
    pub path: PathBuf,
    /// 这一页要跳到的锚点（`None` = 页顶）。
    pub anchor: Option<String>,
    /// 渲染方式（Markdown 走 HTML 生成，HTML 直接交给 WebView）。
    pub kind: DocKind,
}

impl Entry {
    /// 造一页（文档路径 + 可选锚点）。
    pub fn new(path: PathBuf, kind: DocKind, anchor: Option<String>) -> Self {
        Self { path, anchor, kind }
    }

    /// 标题栏里显示的名字（文件名；取不到时用全路径）。
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// 本地导航栈（`Vec` + 游标；上界 [`MAX_DEPTH`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    entries: Vec<Entry>,
    /// 当前页在 `entries` 里的下标。
    cursor: usize,
}

impl Stack {
    /// 以 `root` 为第一页。
    pub fn new(root: Entry) -> Self {
        Self {
            entries: vec![root],
            cursor: 0,
        }
    }

    /// 当前页。
    pub fn current(&self) -> &Entry {
        // 不变量：`entries` 至少一条、`cursor < entries.len()`（所有写路径都维持它）。
        &self.entries[self.cursor]
    }

    /// `(当前第几页（1 基）, 一共几页)`。
    pub fn position(&self) -> (usize, usize) {
        (self.cursor + 1, self.entries.len())
    }

    /// 标题栏里的位置串（`2/5`）。
    pub fn position_text(&self) -> String {
        let (at, total) = self.position();
        format!("{at}/{total}")
    }

    /// 能后退吗。
    pub fn can_back(&self) -> bool {
        self.cursor > 0
    }

    /// 能前进吗。
    pub fn can_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// 后退一页（返回新的当前页；已经在第一页时 `None`）。
    pub fn back(&mut self) -> Option<&Entry> {
        if !self.can_back() {
            return None;
        }
        self.cursor -= 1;
        Some(&self.entries[self.cursor])
    }

    /// 前进一页（返回新的当前页；已经在最后一页时 `None`）。
    pub fn forward(&mut self) -> Option<&Entry> {
        if !self.can_forward() {
            return None;
        }
        self.cursor += 1;
        Some(&self.entries[self.cursor])
    }

    /// 压一页（丢掉前进尾巴、必要时丢最旧的）。返回是否真的压了。
    pub fn push(&mut self, entry: Entry) -> bool {
        if self.current() == &entry {
            return false;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(entry);
        if self.entries.len() > MAX_DEPTH {
            // 丢最旧的一条：游标始终停在末尾（刚压进来的那一页）。
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
        true
    }

    /// 只换当前页的锚点（**不压栈**）。返回锚点是否变了。
    pub fn set_anchor(&mut self, anchor: Option<String>) -> bool {
        if self.current().anchor == anchor {
            return false;
        }
        self.entries[self.cursor].anchor = anchor;
        true
    }

    /// 栈里每一页的路径（诊断 / 测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn paths(&self) -> Vec<PathBuf> {
        self.entries.iter().map(|entry| entry.path.clone()).collect()
    }
}

/// 进入纯预览页之前的正文视口（退出时核对用；**不是**编辑器状态的副本）。
///
/// 只记三个数：它们正是「退出后回到原来的滚动位置」要核对的东西。光标、选区、
/// 折叠状态与标签**不在**这里 —— 纯预览页从不改它们，也就不需要备份。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SavedView {
    /// 视口首行的缓冲行号。
    pub top_line: u64,
    /// 视口首行的软换行段号。
    pub top_seg: u32,
    /// 水平滚动偏移（列）。
    pub x_offset: u32,
}

/// 一个链接在纯预览页里的去向。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// 工作区根内的 Markdown / HTML：压栈并渲染（同路径时只换锚点）。
    Document {
        /// 目标路径。
        path: PathBuf,
        /// 目标类型。
        kind: DocKind,
        /// 目标锚点（`a.md#安装` 的 `安装`）。
        anchor: Option<String>,
    },
    /// 页内锚点：不压栈。
    Anchor(String),
    /// 外部链接：先确认，再交给系统浏览器。
    External(String),
    /// 本地文件，但不是 Markdown / HTML（纯预览页不显示它）。
    Unpreviewable(PathBuf),
    /// 拒绝（理由给标题 / 状态栏）。
    Refused(&'static str),
}

/// 一次导航的结果（`app` 据此决定要不要重建页面）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavOutcome {
    /// 压栈了：当前页变了。
    Pushed,
    /// 只换了锚点：当前页不变。
    Jump,
    /// 外部链接（`app` 走「两次确认」）。
    External(String),
    /// 拒绝（`Session::notice` 已经写好了理由）。
    Refused(String),
}

/// 扩展名 → 文档类型（只有 Markdown / HTML 能进纯预览页）。
pub fn doc_kind(path: &Path) -> Option<DocKind> {
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => Some(DocKind::Markdown),
        "html" | "htm" => Some(DocKind::Html),
        _ => None,
    }
}

/// 把 Markdown 里的一个链接目标解析成 [`LinkAction`]。
///
/// `doc_dir` 是当前文档所在目录（相对链接的基准），`roots` 是工作区根列表。
/// 分类交给 [`url::resolve`]（与 HTML 生成 / 协议处理器同一个判据），本函数只补
/// 「取 fragment」与「按扩展名判类型」两件事。
pub fn link_action(doc_dir: Option<&Path>, raw: &str, roots: &[PathBuf]) -> LinkAction {
    let raw = raw.trim();
    let anchor = fragment_of(raw);
    match url::resolve(doc_dir, raw, roots) {
        Target::Local { path, .. } => match doc_kind(&path) {
            Some(kind) => LinkAction::Document { path, kind, anchor },
            None => LinkAction::Unpreviewable(path),
        },
        Target::Anchor(text) => LinkAction::Anchor(url::percent_decode(&text)),
        Target::External(url) => LinkAction::External(url),
        Target::Blocked(reason) => LinkAction::Refused(reason),
    }
}

/// 把 WebView 导航处理器报上来的一个 `pdc://file/…` 地址解析成 [`LinkAction`]。
///
/// WebView 那边的点击事件只给 URL（不给 Markdown 的原始目标），所以这条路要
/// 走 [`url::request_path`]（与协议处理器同一个换算点），再判「根内 + 类型」。
pub fn action_from_uri(uri: &str, roots: &[PathBuf]) -> LinkAction {
    let anchor = fragment_of(uri);
    match url::request_path(uri) {
        Ok(path) => {
            if !url::is_within_roots(&path, roots) {
                return LinkAction::Refused("目标不在工作区任何根内");
            }
            match doc_kind(&path) {
                Some(kind) => LinkAction::Document { path, kind, anchor },
                None => LinkAction::Unpreviewable(path),
            }
        }
        Err(reason) => LinkAction::Refused(reason),
    }
}

/// 取 URL 里的 fragment（`#` 之后；空串 → `None`）。
fn fragment_of(raw: &str) -> Option<String> {
    let (_, fragment) = raw.split_once('#')?;
    if fragment.is_empty() {
        return None;
    }
    Some(url::percent_decode(fragment))
}

/// 一次纯预览会话：导航栈 + 引擎 + 回退原因 + 一行可见提示。
///
/// # 为什么它不是 `app.rs` 里的几个字段
///
/// 与 `ipc::SyncGuard` / `policy::decide` 同一条纪律：把「什么时候压栈 / 后退到哪 /
/// 标题写什么」做成一个能被 `cargo test` 直接断言的值。`app` 只拿它去渲染。
pub struct Session {
    stack: Stack,
    /// 这一页用哪个引擎（进入时由 `policy::decide` 定下）。
    mode: Mode,
    /// 为什么没用 WebView（`None` = 正在用 WebView）。
    reason: Option<Reason>,
    /// 进入纯预览页之前侧预览是不是开着（退出时恢复）。
    restore_preview: bool,
    /// 标题栏最后一段：导航被拒 / 外链待确认之类的**短句**。
    notice: Option<String>,
    /// 进入前的正文视口。
    saved: SavedView,
}

impl Session {
    /// 进入纯预览页。
    pub fn new(
        entry: Entry,
        mode: Mode,
        reason: Option<Reason>,
        restore_preview: bool,
        saved: SavedView,
    ) -> Self {
        Self {
            stack: Stack::new(entry),
            mode,
            reason,
            restore_preview,
            notice: None,
            saved,
        }
    }

    /// 当前页。
    pub fn current(&self) -> &Entry {
        self.stack.current()
    }

    /// 这一页用哪个引擎。
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// 回退原因（`None` = WebView）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn reason(&self) -> Option<&Reason> {
        self.reason.as_ref()
    }

    /// 进入前侧预览开着吗（退出时据此决定「恢复分栏」还是「关掉预览」）。
    pub fn restore_preview(&self) -> bool {
        self.restore_preview
    }

    /// 进入前的正文视口。
    pub fn saved(&self) -> SavedView {
        self.saved
    }

    /// 最近一条可见提示。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 写一条可见提示（下一次成功导航时清掉）。
    pub fn set_notice(&mut self, text: impl Into<String>) {
        self.notice = Some(text.into());
    }

    /// 栈位置（`2/5`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn position_text(&self) -> String {
        self.stack.position_text()
    }

    /// 能后退吗。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_back(&self) -> bool {
        self.stack.can_back()
    }

    /// 能前进吗。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_forward(&self) -> bool {
        self.stack.can_forward()
    }

    /// 一个链接点了之后会发生什么（**唯一的压栈判据**）。
    pub fn navigate(&mut self, action: LinkAction) -> NavOutcome {
        match action {
            LinkAction::Document {
                path,
                kind,
                anchor,
            } => {
                if path == self.stack.current().path {
                    // 同一份文档：只换锚点（**不压栈**）。
                    self.stack.set_anchor(anchor);
                    self.notice = None;
                    NavOutcome::Jump
                } else {
                    self.stack.push(Entry { path, anchor, kind });
                    self.notice = None;
                    NavOutcome::Pushed
                }
            }
            LinkAction::Anchor(anchor) => {
                self.stack.set_anchor(Some(anchor));
                self.notice = None;
                NavOutcome::Jump
            }
            LinkAction::External(url) => NavOutcome::External(url),
            LinkAction::Unpreviewable(path) => {
                let message = format!(
                    "纯预览页只显示 Markdown / HTML：{}",
                    file_label(&path)
                );
                self.notice = Some(message.clone());
                NavOutcome::Refused(message)
            }
            LinkAction::Refused(reason) => {
                let message = format!("链接被拒绝：{reason}");
                self.notice = Some(message.clone());
                NavOutcome::Refused(message)
            }
        }
    }

    /// 后退一页（`None` = 已经在第一页）。
    pub fn back(&mut self) -> Option<&Entry> {
        let moved = self.stack.back();
        if moved.is_some() {
            self.notice = None;
        }
        moved
    }

    /// 前进一页（`None` = 已经在最后一页）。
    pub fn forward(&mut self) -> Option<&Entry> {
        let moved = self.stack.forward();
        if moved.is_some() {
            self.notice = None;
        }
        moved
    }

    /// 标题栏那一行：文件名 · 位置 · 引擎 · 回退原因 · 提示 · 退出键。
    ///
    /// # 为什么把「Esc 退出」写进标题
    ///
    /// 纯预览页按需求**不画状态栏**，而它是「没有标签栏、没有侧栏」的全窗模式 ——
    /// 用户看不到任何 chrome 提示。这一行是唯一的退出口与位置说明。
    pub fn header(&self) -> String {
        let mut out = format!(
            "纯预览：{} · {} · {}",
            self.stack.current().name(),
            self.stack.position_text(),
            engine_label(self.mode)
        );
        if let Some(reason) = &self.reason {
            out.push_str(" · 自绘回退：");
            out.push_str(&reason.short());
        }
        if let Some(notice) = &self.notice {
            out.push_str(" · ");
            out.push_str(notice);
        }
        out.push_str(" · Esc 退出 · Alt+←/→ 翻页");
        out
    }
}

/// 引擎的短名字（标题栏用）。
pub fn engine_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Webview => "WebView2",
        Mode::Native => "自绘",
    }
}

/// 一个路径的显示名（文件名；取不到时全路径）。
fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from(r"C:\work")]
    }

    fn doc_dir() -> PathBuf {
        PathBuf::from(r"C:\work\guide")
    }

    fn entry(path: &str) -> Entry {
        Entry::new(PathBuf::from(path), DocKind::Markdown, None)
    }

    fn session() -> Session {
        Session::new(
            entry(r"C:\work\guide\a.md"),
            Mode::Webview,
            None,
            false,
            SavedView::default(),
        )
    }

    fn go(session: &mut Session, raw: &str) -> NavOutcome {
        session.navigate(link_action(Some(&doc_dir()), raw, &roots()))
    }

    #[test]
    fn a_local_link_pushes_and_back_forward_walk_the_stack() {
        let mut session = session();
        assert_eq!(session.position_text(), "1/1");
        assert_eq!(go(&mut session, "b.md"), NavOutcome::Pushed);
        assert_eq!(session.position_text(), "2/2");
        assert_eq!(session.current().path, PathBuf::from(r"C:\work\guide\b.md"));
        assert_eq!(go(&mut session, "c.md"), NavOutcome::Pushed);
        assert_eq!(session.position_text(), "3/3");
        // 后退 → 前进。
        assert_eq!(session.back().unwrap().path, PathBuf::from(r"C:\work\guide\b.md"));
        assert_eq!(session.position_text(), "2/3");
        assert_eq!(session.back().unwrap().path, PathBuf::from(r"C:\work\guide\a.md"));
        assert_eq!(session.position_text(), "1/3");
        assert!(!session.can_back());
        assert_eq!(session.back(), None, "第一页再后退必须返回 None");
        assert_eq!(session.forward().unwrap().path, PathBuf::from(r"C:\work\guide\b.md"));
        assert_eq!(session.forward().unwrap().path, PathBuf::from(r"C:\work\guide\c.md"));
        assert_eq!(session.forward(), None, "最后一页再前进必须返回 None");
        assert!(session.can_back() && !session.can_forward());
    }

    #[test]
    fn an_anchor_link_replaces_the_current_anchor_without_pushing() {
        let mut session = session();
        assert_eq!(go(&mut session, "#安装"), NavOutcome::Jump);
        assert_eq!(session.position_text(), "1/1", "锚点不压栈");
        assert_eq!(session.current().anchor.as_deref(), Some("安装"));
        // 同一文档 + 锚点：还是不压栈。
        assert_eq!(go(&mut session, "a.md#其它"), NavOutcome::Jump);
        assert_eq!(session.position_text(), "1/1");
        assert_eq!(session.current().anchor.as_deref(), Some("其它"));
        // 跨文档 + 锚点：压栈，锚点跟着新页走。
        assert_eq!(go(&mut session, "b.md#安装"), NavOutcome::Pushed);
        assert_eq!(session.position_text(), "2/2");
        assert_eq!(session.current().anchor.as_deref(), Some("安装"));
    }

    #[test]
    fn pushing_after_back_drops_the_forward_tail() {
        let mut session = session();
        go(&mut session, "b.md");
        go(&mut session, "c.md");
        session.back();
        assert!(session.can_forward());
        assert_eq!(go(&mut session, "d.md"), NavOutcome::Pushed);
        assert_eq!(session.position_text(), "3/3");
        assert!(!session.can_forward(), "压栈必须丢掉前进尾巴");
        assert_eq!(
            session.back().unwrap().path,
            PathBuf::from(r"C:\work\guide\b.md")
        );
    }

    #[test]
    fn the_stack_is_bounded_and_keeps_the_position_visible() {
        let mut session = session();
        for i in 0..(MAX_DEPTH + 3) {
            go(&mut session, &format!("p{i}.md"));
        }
        let (at, total) = session.stack.position();
        assert_eq!(total, MAX_DEPTH, "栈必须停在上界");
        assert_eq!(at, MAX_DEPTH, "游标停在最新一页");
        assert_eq!(session.position_text(), format!("{MAX_DEPTH}/{MAX_DEPTH}"));
        // 最旧的那些被丢掉了：第一页已经不是进入时那一页。
        let paths = session.stack.paths();
        assert!(!paths.iter().any(|p| p.ends_with("a.md")), "最旧的页必须被丢掉");
        assert!(paths.last().unwrap().ends_with(format!("p{}.md", MAX_DEPTH + 2)));
    }

    #[test]
    fn refused_targets_do_not_touch_the_stack_but_are_visible() {
        let mut session = session();
        // `..` / 越界 / `file://` / `javascript:` 全部在 `url::resolve` 里被拒。
        for raw in [
            "../secret.md",
            r"E:\secret.md",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
        ] {
            let outcome = go(&mut session, raw);
            assert!(matches!(outcome, NavOutcome::Refused(_)), "{raw} → {outcome:?}");
            assert_eq!(session.position_text(), "1/1", "{raw} 不能压栈");
            let notice = session.notice().expect("拒绝必须留下可见理由");
            assert!(notice.contains("链接被拒绝"), "{notice}");
        }
        // 外部链接不是「拒绝」：它是「先确认」。
        assert_eq!(
            go(&mut session, "https://example.com/x"),
            NavOutcome::External("https://example.com/x".into())
        );
        assert_eq!(session.position_text(), "1/1");
    }

    #[test]
    fn only_markdown_and_html_can_enter_the_pure_page() {
        let mut session = session();
        for raw in ["a.png", "a.zip", "a.txt"] {
            let action = link_action(Some(&doc_dir()), raw, &roots());
            assert!(
                matches!(action, LinkAction::Unpreviewable(_)),
                "{raw} → {action:?}"
            );
            let outcome = session.navigate(action);
            assert!(matches!(outcome, NavOutcome::Refused(_)), "{raw} → {outcome:?}");
            assert!(session.notice().unwrap().contains("只显示 Markdown / HTML"));
        }
        assert_eq!(session.position_text(), "1/1");
        // HTML 可以进（渲染方式不同，但仍是纯预览页的一页）。
        let action = link_action(Some(&doc_dir()), "b.html", &roots());
        assert!(matches!(
            action,
            LinkAction::Document {
                kind: DocKind::Html,
                ..
            }
        ));
        assert_eq!(session.navigate(action), NavOutcome::Pushed);
    }

    #[test]
    fn a_pdc_uri_is_classified_like_the_protocol_handler() {
        // WebView 导航处理器只给 URL：`pdc://file/…` 与页面形都要能解析。
        for uri in [
            "pdc://file/C%3A/work/guide/b.md",
            "http://pdc.file/C%3A/work/guide/b.md",
        ] {
            let action = action_from_uri(uri, &roots());
            assert_eq!(
                action,
                LinkAction::Document {
                    path: PathBuf::from(r"C:\work\guide\b.md"),
                    kind: DocKind::Markdown,
                    anchor: None
                },
                "{uri}"
            );
        }
        // 带锚点：fragment 单独取出来（路径解析仍走 `request_path`）。
        let action = action_from_uri(
            "pdc://file/C%3A/work/guide/b.md#%E5%AE%89%E8%A3%85",
            &roots(),
        );
        assert!(matches!(
            action,
            LinkAction::Document {
                anchor: Some(ref anchor),
                ..
            } if anchor == "安装"
        ));
        // 越界 / 穿越 / 非 HTML：拒绝或明确「不可预览」。
        assert_eq!(
            action_from_uri("pdc://file/D%3A/secret.md", &roots()),
            LinkAction::Refused("目标不在工作区任何根内")
        );
        assert_eq!(
            action_from_uri("pdc://file/C%3A/work/%2e%2e/secret.md", &roots()),
            LinkAction::Refused("路径里含 `..`")
        );
        assert!(matches!(
            action_from_uri("pdc://file/C%3A/work/a.png", &roots()),
            LinkAction::Unpreviewable(_)
        ));
    }

    #[test]
    fn the_header_names_the_file_position_engine_and_the_exit_key() {
        let mut session = Session::new(
            entry(r"C:\work\guide\README.md"),
            Mode::Native,
            Some(Reason::RuntimeMissing),
            false,
            SavedView::default(),
        );
        let header = session.header();
        assert!(header.contains("纯预览：README.md"), "{header}");
        assert!(header.contains("1/1"), "{header}");
        assert!(header.contains("自绘"), "{header}");
        assert!(header.contains("未安装 WebView2"), "回退原因必须可见：{header}");
        assert!(header.contains("Esc 退出"), "{header}");
        assert!(header.contains("Alt+←/→"), "{header}");
        // 导航被拒 → 理由进标题（状态栏是隐藏的，这是唯一可见的地方）。
        go(&mut session, "https://example.com/x");
        session.navigate(LinkAction::Refused("链接里不允许 `..`"));
        assert!(session.header().contains("链接被拒绝：链接里不允许 `..`"));
        // 一次成功的导航会清掉提示。
        session.navigate(LinkAction::Document {
            path: PathBuf::from(r"C:\work\guide\b.md"),
            kind: DocKind::Markdown,
            anchor: None,
        });
        assert!(!session.header().contains("链接被拒绝"), "{}", session.header());
        assert_eq!(session.position_text(), "2/2");
    }

    #[test]
    fn a_session_never_holds_a_document_and_reports_its_saved_view() {
        // 「不改文档 / 不进会话」在类型上的形式：Session 只装路径与三个数。
        let saved = SavedView {
            top_line: 42,
            top_seg: 1,
            x_offset: 7,
        };
        let session = Session::new(
            entry(r"C:\work\guide\a.md"),
            Mode::Webview,
            None,
            true,
            saved,
        );
        assert_eq!(session.saved(), saved);
        assert!(session.restore_preview());
        assert!(session.reason().is_none());
        // 引擎标签是纯函数，不随会话变化。
        assert_eq!(engine_label(Mode::Webview), "WebView2");
        assert_eq!(engine_label(Mode::Native), "自绘");
    }
}
