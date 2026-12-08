//! **批次 1.1（PLAN §3）**：多缓冲的模型层 —— `Documents` 容器 + `active` 间接层。
//!
//! # 这一层是什么，不是什么
//!
//! ```text
//!   app.rs 的四条主路径（编辑 / 保存 / 搜索 / 高亮）
//!                 │
//!                 ▼   run.documents.active()          ← 唯一的「当前文档」入口
//!          ┌──────────────┐
//!          │  Documents   │   N 个 Buffer，一个下标 active
//!          └──────┬───────┘
//!                 ▼
//!          ┌──────────────┐
//!          │   Buffer     │   Document + 这个文档自己的 视图/索引/编辑器/高亮引擎/元信息
//!          └──────┬───────┘
//!                 ▼
//!          ┌──────────────┐
//!          │  Document    │   ← **本批次一个字节都没有改**（阶段二的片段树 / 事务 / 撤销栈）
//!          └──────────────┘
//! ```
//!
//! **是**：一层纯粹的间接层。所有「拿当前文档的某样东西」的动作都从这里过。
//! **不是**：标签栏 UI（批次 1.2）、关闭标签的视觉（1.2）、跨文件的撤销（不做）。
//!
//! # 为什么放在 shell 层，而不是 core
//!
//! 1. `Document` 的不变量（片段树 / 编辑事务 / 撤销栈）是阶段二的全部成果。
//!    这层只做「持有与切换」，一次都不需要碰它们 —— 放进 `core` 就等于给
//!    「哪天顺手改一下 `Document`」开了一个入口，而那正是 PLAN §3 那条纪律要挡的。
//! 2. `Buffer` 里装的东西有一半是 shell 的概念：`crate::editor::Editor`（光标 /
//!    撤销批次策略）、`crate::scroll::Viewport`（已排版行）、`crate::indent::IndentStyle`、
//!    `highlight::Engine`。core 不认识它们，也不该认识（依赖方向是 shell → core）。
//! 3. 批次 1.2 的标签栏、1.3 的「关闭标签释放索引」都发生在 shell。容器在这里，
//!    那两个批次就只是「往 `Documents` 上加方法」，不用跨 crate 改。
//!
//! # 不变量（这一节就是这层的契约）
//!
//! | # | 不变量 | 由谁保证 |
//! |---|---|---|
//! | I1 | `buffers` 永不为空：至少有一个缓冲（哪怕它是「打开失败」的空缓冲） | [`Documents::single`]、[`Documents::close`] 拒绝关掉最后一个 |
//! | I2 | `active < buffers.len()` | 三个改 `active` 的方法都夹紧；`close` 之后重夹 |
//! | I3 | `active` 的所有权只在本模块内变（`app.rs` 只能通过方法改） | 字段私有 + 只有 `&self` / `&mut` 两类访问器 |
//! | I4 | 每个 `Buffer` 的 `document` / `index` / `view` / `editing` / `engine` **只属于它自己** | 它们是 `Buffer` 的字段，没有 `static`、没有跨缓冲的别名 |
//! | I5 | 切换 `active` 不改动任何 `Buffer` 的内容 | [`Documents::switch_to`] / [`Documents::cycle`] 只写 `self.active` |
//! | I6 | `active()` / `active_mut()` 在越界时返回 `None`（不 panic、不夹紧） | 越界只可能来自内部 bug；静默夹紧会让 bug 变成「悄悄切到另一个文件」 |
//!
//! I4 与 I5 一起就是 PLAN §3 的验收标准「同开 5 个文件，编辑 / 撤销 / 保存互不干扰」：
//! 每个 `Buffer` 自带**自己的**撤销栈（在 `Document` 里）、自己的光标、自己的视口、
//! 自己的索引。切换只改一个 `usize`，所以「切过去再切回来」在任何东西上都留不下痕迹。
//!
//! # 与 `WindowRun` 旧字段的对应关系（一个字段都没丢）
//!
//! | 旧（`WindowRun`，单文档） | 新（`Buffer`，每文档一份） |
//! |---|---|
//! | `opened: OpenResult`（含 `doc` / `index` / `view` / `tier` / `conformance` / `report`） | `buffer.opened` |
//! | `editing: Option<Editing>` | `buffer.editing` |
//! | `highlight: Option<Engine>` | `buffer.engine` |
//! | `highlight_lang` / `highlight_tier` | `buffer.lang` / `buffer.tier` |
//! | `save_job` | `buffer.save_job` |
//! | `title_base` | `buffer.path`（标题由 [`WindowRun::title_base`] 按它拼） |
//!
//! 被**提升**到文档之上的那些（不属于任何一个文件，属于窗口）：
//! `title_dirty_shown`、`asking_close`、`quit_after_save`、`force_quit`、
//! `pending_focus`、`index_timer`、`search`、`backup_found`、`layer` 等。
//! 判据是「它描述的是不是『哪个文件』」—— 不是的就不进 `Buffer`。

use crate::app::{Editing, IndexState, OpenResult};

/// 一个打开着的文档，以及**它自己的**全部状态。
///
/// 字段都是 `pub(crate)`：`app.rs` 是这一层唯一的使用者，而它需要一个字段一个字段地
/// 借出去（`(&mut doc, &mut index)` 这类双借用）。用方法封装会把这些双借用变成
/// 一堆 `split` 辅助函数，反而离「借用检查器会替你发现的错」更远。
///
/// # 为什么 `document` 不在这里，而是在 `opened.doc` 里
///
/// 因为它一直在那儿（`OpenResult::doc: Option<Document>`），而本批次的纪律是
/// **不改 `Document` 本体、也不动它已经定型的持有方式**。把 `doc` 从 `opened`
/// 里搬出来是一次纯搬家，但它会让 `open_file_indexed` / `finalize_t1` /
/// `highlight_first_screen` 三个「按 `OpenResult` 工作」的函数全部改签名 ——
/// 那是「一次动两层」，而 PLAN §3 要求一次只动一层。
///
/// 代价是多一层 `Option`（`opened.doc`）与多一层间接（`active().opened.doc`）。
/// 前者本来就在（打开失败时没有文档），后者由 `Buffer::doc()` / `Buffer::doc_mut()`
/// 两个访问器吸收掉了。
pub struct Buffer {
    /// 打开这个文件时的全部产物：`Document`、首屏视图、行索引、档位、元信息。
    pub(crate) opened: OpenResult,
    /// 光标 + 撤销批次策略（`None` = 没有可编辑的文档：打开失败 / 二进制档）。
    pub(crate) editing: Option<Editing>,
    /// 这个文件的高亮引擎（第一次 `refresh_highlight` 时建）。
    pub(crate) engine: Option<projectdocs_highlight::Engine>,
    /// 这个文件被识别出的语言（打开时定下，永不改变）。
    pub(crate) lang: projectdocs_text::Lang,
    /// 这个文件的降级档位（打开时定下，永不提升 —— SPEC §8.2）。
    pub(crate) tier: projectdocs_text::Tier,
    /// 这个文件正在跑的那次保存（`None` = 没在保存）。
    pub(crate) save_job: Option<crate::save_worker::SaveJob>,
    /// 文件路径（绝对/相对都由命令行/对话框给；标题栏与 `recovery` 用它）。
    pub(crate) path: std::path::PathBuf,
    /// **批次 1.2（FR-1.8）**：外部改动的监听（基线指纹 + 节流）。
    ///
    /// # 为什么跟着缓冲走
    ///
    /// 每个标签打开的是不同文件，基线当然不同；切标签之后各自的基线必须保留
    /// （切回去不该「忘了自己上次是什么样」）。所以它与 `Viewport` / `Engine` 同寿，
    /// 是 `Buffer` 的字段而不是一个进程级表 —— 与 1.4 拒绝全局编码表的同一条理由。
    pub(crate) watch: crate::reload::Watch,
    pub(crate) external: crate::reload::ExternalState,
    /// **D04**：临时无标题文档（文件名显示「无标题」，保存走另存为）。
    pub(crate) untitled: bool,
    /// **F5-3**：这个缓冲的文件**已经从磁盘上删掉**（在树里删的）。
    ///
    /// 缓冲**不因此销毁**：用户可能还有没保存的改动，静默丢掉内容是数据丢失。
    /// 它只影响三件事：标签上标「（已删除）」、下一次保存**默认走另存为**、
    /// 成功保存 / 另存为之后清空。
    pub(crate) deleted_on_disk: bool,
    /// **E16**：下次保存的目标格式（`None` = 按源编码 / 源 EOL 原样写）。
    pub(crate) save_format: crate::save_format::SaveFormat,
    /// 本标签折叠标题的 0 基行号；切换标签与会话恢复共用。
    pub(crate) folded_lines: Vec<u64>,
    /// **切片 A3**：行级书签（行首字节偏移）。
    pub(crate) bookmarks: crate::bookmark::Set,
    /// **切片 A2**：Mark All 的临时高亮区间（不持久化，编辑/重载时清空）。
    pub(crate) marks: crate::marks::Marks,
    /// **切片 A3**：从会话读回的**行号**书签，等行索引就绪后再换成偏移。
    ///
    /// # 为什么不在恢复时直接 `doc.offset_of_line`
    ///
    /// 1 GiB 文件的第 100 万行要按 I/O 数过去（与打开路径上那条已修掉的回归同一
    /// 个坑）。索引就绪后 `LineIndex::offset_of_line` 只走 L1/L2 锚点，是微秒级。
    /// 索引永远不就绪（后台失败 / 无索引）时这些书签**不恢复** —— 比在启动路径上
    /// 扫全文诚实，也写在 USER-MANUAL 的已知限制里。
    pub(crate) pending_bookmarks: Vec<u64>,
    /// **切片 F1（ROADMAP §4.6）**：置顶（固定在标签栏最左）。
    ///
    /// # 为什么是**缓冲的字段**而不是会话/视图的字段
    ///
    /// 「置顶」回答的是「这个文件在我当前的工作集里排第几」—— 它跟着文件走，
    /// 而不是跟着某个下标走：关掉别的标签、拖动标签、切视图之后，被置顶的那一个
    /// 还是它。存下标会在每一次 `remove` 之后失效（那是 `session.rs` 里
    /// 「用行号而不是偏移」同一条理由）。
    ///
    /// 顺序由 [`Documents::set_pinned`] / [`Documents::normalize_pins`] 维护成
    /// 「置顶的在前」的稳定分区；绘制层面再画一条自绘竖条（`tabmanage::pin_mark_rect`）。
    pub(crate) pinned: bool,
}

/// **E05**：两个路径是否指向同一文件（字面 → 规范化 → Windows 大小写）。
fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (
        std::fs::canonicalize(a),
        std::fs::canonicalize(b),
    ) {
        return ca == cb;
    }
    cfg!(windows) && a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

impl Buffer {
    /// 从一个打开结果建缓冲。
    ///
    /// `editing` 由调用方给（它要看 `opened.error` / `opened.doc` / 窗口行数），
    /// `path` 也由调用方给（`OpenResult::file_name` 只是短名，拼标题要全路径）。
    pub(crate) fn new(
        opened: OpenResult,
        editing: Option<Editing>,
        path: std::path::PathBuf,
    ) -> Self {
        let lang = opened
            .conformance
            .as_ref()
            .map_or(projectdocs_text::Lang::PlainText, |c| c.lang);
        let tier = opened.tier;
        Self {
            opened,
            editing,
            engine: None,
            lang,
            tier,
            save_job: None,
            // **批次 1.2**：基线是**此刻**的文件事实。打开失败的缓冲（文件不存在）
            // 也会得到一个 `exists: false` 的基线 —— 于是它不会反复报「文件不见了」。
            watch: crate::reload::Watch::new(&path),
            external: crate::reload::ExternalState::Clean,
            path,
            untitled: false,
            deleted_on_disk: false,
            save_format: crate::save_format::defaults(),
            folded_lines: Vec::new(),
            bookmarks: crate::bookmark::Set::new(),
            marks: crate::marks::Marks::new(),
            pending_bookmarks: Vec::new(),
            // **切片 F1**：新开的标签一律未置顶。
            pinned: false,
        }
    }

    /// **切片 A3**：把会话读回的行号书签换成行首偏移（索引就绪时）。
    ///
    /// 没就绪就原样留着，等 `poll_index` 把索引装好后由同一函数再调一次。
    pub(crate) fn resolve_pending_bookmarks(&mut self) {
        if self.pending_bookmarks.is_empty() {
            return;
        }
        let crate::documents::Buffer {
            opened,
            bookmarks,
            pending_bookmarks,
            ..
        } = self;
        let crate::app::OpenResult { doc, index, .. } = opened;
        let Some(doc) = doc.as_mut() else {
            pending_bookmarks.clear();
            return;
        };
        let crate::app::IndexState::Ready(index) = index else {
            return;
        };
        let Some(total) = index.total_lines() else {
            return;
        };
        let lines: Vec<u64> = pending_bookmarks.drain(..).collect();
        let resolved = crate::bookmark::Set::from_lines(&lines, total, |line| {
            index.offset_of_line(line, doc)
        });
        // **合并**而不是覆盖：等索引的这段时间里用户可能已经手动加了书签。
        for offset in resolved.offsets() {
            if !bookmarks.contains(*offset) {
                let _ = bookmarks.toggle(*offset);
            }
        }
    }

    /// 这个缓冲的文档（没有 = 打开失败 / 二进制档）。
    pub(crate) fn doc(&self) -> Option<&projectdocs_core::Document> {
        self.opened.doc.as_ref()
    }

    /// 这个缓冲的文档（可变）。
    pub(crate) fn doc_mut(&mut self) -> Option<&mut projectdocs_core::Document> {
        self.opened.doc.as_mut()
    }

    /// 这个缓冲的已排版行（首屏视图。滚动 / 编辑之后它是**活的**）。
    ///
    /// 批次 1.2 的标签栏与「切换不丢滚动位置」都要读它：每个缓冲保存着**自己**
    /// 上一次的已排版行（`refollow` / `apply_scroll` 写的是 `opened.view`）。
    ///
    /// `#[allow(dead_code)]` 的理由：批次 1.1 的生产路径全部经过
    /// `app.rs` 里的 `&mut buf.opened.view`（重排要可变借用，走不了这个只读访问器），
    /// 所以这个只读版本目前只有测试在用。它留在**生产**分支里而不是 `#[cfg(test)]`：
    /// 1.2 的标签栏要用它（`Buffer` 是 shell 的类型，不该在编译期分两套形状）。
    #[allow(dead_code)]
    pub(crate) fn view(&self) -> &projectdocs_text::TextView {
        &self.opened.view
    }

    /// 这个缓冲的行索引状态。
    pub(crate) fn index(&self) -> &IndexState {
        &self.opened.index
    }

    /// 打开失败的原因（`None` = 打开成功）。
    pub(crate) fn error(&self) -> Option<&str> {
        self.opened.error.as_deref()
    }

    /// 状态栏/标题用的短文件名。
    ///
    /// 批次 1.2 的标签标题就是它。本批次生产路径用不到（状态栏的短名走
    /// `OpenResult::file_name`），测试用它做断言。
    #[allow(dead_code)]
    pub(crate) fn file_name(&self) -> &str {
        if self.untitled {
            "无标题"
        } else {
            &self.opened.file_name
        }
    }

    /// **D04**：标成临时无标题文档（标签/标题显示「无标题」）。
    pub(crate) fn set_untitled(&mut self, untitled: bool) {
        self.untitled = untitled;
    }

    /// **D04**：临时无标题文档吗（保存时要走另存为）。
    pub(crate) fn is_untitled(&self) -> bool {
        self.untitled
    }

    /// **切片 F1**：置顶了吗（标签栏最左 + 自绘竖条）。
    pub(crate) fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// 完整路径（标题栏 `ProjectDocs — <路径>` 与 `recovery::find_for` 用它）。
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 改这个缓冲归属的路径（`另存为` 之后）。
    pub(crate) fn set_path(&mut self, path: std::path::PathBuf) {
        self.untitled = false;
        // **F5-3**：换了路径就意味着"这个文件现在在磁盘上有地方了" —— 已删除标记失效。
        self.deleted_on_disk = false;
        self.opened.file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.path = path;
    }

    /// **F5-3**：这个缓冲的文件在磁盘上被删掉了吗。
    pub(crate) fn is_deleted_on_disk(&self) -> bool {
        self.deleted_on_disk
    }

    /// **F5-3**：保存**必须**先问目标路径吗（无标题，或文件已被删掉）。
    pub(crate) fn needs_target_before_save(&self) -> bool {
        self.untitled || self.deleted_on_disk
    }

    /// 这个缓冲有未保存改动吗（没有文档 = 不 dirty）。
    pub(crate) fn is_dirty(&self) -> bool {
        self.doc().is_some_and(|d| d.is_dirty())
    }

    /// 文档长度（没有文档 = 0）。替换之后把光标夹回合法范围要用它。
    pub(crate) fn len(&self) -> u64 {
        self.doc().map(|d| d.len()).unwrap_or(0)
    }

    /// **批次 1.3**：把这个缓冲身上的**外部资源**立刻放开（不等 `Drop`）。
    ///
    /// # 它放开什么，不放开什么
    ///
    /// | 资源 | 这里做 | 什么时候做 |
    /// |---|---|---|
    /// | 后台索引线程 | `cancel()` + `join`（经 [`IndexState::release_background`]） | **现在** |
    /// | 保存线程 | `cancel()`（不 `join` —— 见下） | **现在** |
    /// | `Document` / 映射 / `LineIndex` / `Engine` / 首屏视图 | 什么都不做 | `Buffer` 真的 drop 时（内存由 `Drop` 释放，没人能提前「部分 drop」） |
    ///
    /// # 为什么保存线程只 cancel 不 join
    ///
    /// 索引线程的 `join` 等的是一个 4 MiB 步（毫秒级，可接受）；
    /// 而保存线程可能正处在一次 1 GiB 的全量写里（秒级）。关闭一个标签时把
    /// 用户卡在「等上一次保存写完」上是不可接受的 —— 而且**不应该**：用户按
    /// `Ctrl+W` 关的是一个他确认过的标签（`close::decide` 在 `saving` 时返回
    /// `SaveThenQuit`，根本走不到这里）。这里的 `cancel` 是给「保存线程已经
    /// 收尾但句柄还挂着」那种尾巴用的，真正的 `join` 留给 `SaveJob::drop`。
    ///
    /// # 为什么关标签要调它，而不是等 `Vec::remove` 把 `Buffer` drop 掉
    ///
    /// 因为 `Drop` 会在 `close` **返回之后**的某个时刻发生（实际是同一行，但
    /// 语义上不由 `close` 保证），而「关闭标签释放索引」的验收要的是**可观测的
    /// 那一刻**：`close` 返回时线程就已经不在了。1.3 的测试
    /// `closing_a_tab_cancels_its_running_index_before_returning` 钉的就是它。
    pub(crate) fn release(&mut self) {
        self.opened.index.release_background();
        if let Some(job) = &self.save_job {
            job.cancel();
        }
    }
}

/// **本批次的核心**：N 个缓冲 + 一个 `active` 下标。
///
/// 见模块文档的不变量表（I1–I6）。三个字段之外没有任何东西 —— 这层刻意做得这么薄：
/// 它唯一的价值是「让所有旧代码都改成从 `active()` 取」，从而在批次 1.2 变成
/// 「切换 `active`」时，所有路径自然跟着走。
pub struct Documents {
    /// 至少一个（I1）。
    buffers: Vec<Buffer>,
    /// 当前缓冲的下标（I2）。
    active: usize,
    /// **批次 1.2 的接口**：下一次给主线程处理动作时，视口要不要按新 `active` 重建。
    ///
    /// 为什么现在就留这个字段：切换 `active` 之后，`AppState`（窗口过程看到的那一侧）
    /// 里还是**上一个**文件的已排版行、光标矩形、颜色区间。把「重建」这件事写在
    /// [`Documents::switch_to`] 里做不到（它拿不到 `HWND`，也不该知道有窗口）；
    /// 写在调用方又有「忘了」的可能。所以记一个待办标记，由 `app::activate_document`
    /// 消费 —— 那是 1.2 唯一需要的接线点，本批次先把它留好并在单测里钉住。
    pending_focus: bool,
}

impl Documents {
    /// 单文档（本批次 `app.rs` 生产路径的**唯一**建法）。
    ///
    /// 与旧行为逐字节一致：一个缓冲、`active = 0`、没有待重建标记。
    pub fn single(buffer: Buffer) -> Self {
        Self {
            buffers: vec![buffer],
            active: 0,
            pending_focus: false,
        }
    }

    /// 开着的文档数（≥ 1，I1）。
    ///
    /// `#[allow(dead_code)]`：批次 1.2 的标签栏要它（画 N 个标签、决定
    /// `Ctrl+Tab` 吞不吞键）；本批次生产路径只有一个缓冲，用不到。
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// 永远 `true`（I1 的直接推论）。留着它是为了 `clippy::len_without_is_empty`，
    /// 也是为了把这个不变量写成代码。
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// 当前缓冲的下标。
    ///
    /// 生产路径目前用不到（没有任何分支会问「当前是第几个」）；它是 1.2 的
    /// 标签栏高亮那一个标签时要看的数，也是测试断言 `active` 的入口。
    #[allow(dead_code)]
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// 当前缓冲（I6：越界返回 `None`）。
    pub fn active(&self) -> Option<&Buffer> {
        self.buffers.get(self.active)
    }

    /// 当前缓冲（可变）。
    pub fn active_mut(&mut self) -> Option<&mut Buffer> {
        self.buffers.get_mut(self.active)
    }

    /// 全部缓冲（只读，按打开顺序）。批次 1.2 的标签栏从这里取标题。
    #[allow(dead_code)]
    pub fn buffers(&self) -> &[Buffer] {
        &self.buffers
    }

    /// 全部缓冲（可变）。
    ///
    /// 为什么需要它：`Document::read_range` 是 `&mut`（它会推进映射窗口），而
    /// 「逐个检查每个缓冲自己的内容」这件事在测试与 1.3 的内存验收里都要做。
    /// 生产路径仍然只走 `active_mut()` —— 那是「当前文档」的唯一入口。
    ///
    /// `#[allow(dead_code)]`：目前只有测试用它（「5 个文档互不干扰」那条要对
    /// **每一个**缓冲读一次内容）。1.3 的「关闭标签释放索引」的内存验收也要它。
    #[allow(dead_code)]
    pub fn buffers_mut(&mut self) -> &mut [Buffer] {
        &mut self.buffers
    }

    /// **F5-3**：磁盘上删掉了一个路径 —— 指向它的缓冲（以及**目录里的**缓冲）打上标记。
    ///
    /// 返回被标记的缓冲数。**不销毁任何缓冲**：删除一个打开着的文件不该顺手丢掉
    /// 用户没保存的改动（那正是 F5-3 要求"缓冲保留"的原因）。
    pub fn mark_deleted(&mut self, path: &std::path::Path) -> usize {
        let mut marked = 0;
        for buffer in &mut self.buffers {
            let hit = buffer.path == path || buffer.path.starts_with(path);
            if hit {
                buffer.deleted_on_disk = true;
                marked += 1;
            }
        }
        marked
    }
    /// **F4-5**：磁盘上的改名已经完成 —— 让指向 `from` 的缓冲改认 `to`。
    ///
    /// # 三种结果（每一种都在 `documents` 的单测里钉住）
    ///
    /// | 情形 | 返回 |
    /// |---|---|
    /// | 没有缓冲指向 `from` | `Ok(false)`（树里改名一个没打开的文件就走这条） |
    /// | 有一个缓冲指向 `from` | `Ok(true)`，路径 / 短名 / 监听基线一起换 |
    /// | `to` 已被**另一个**缓冲占着 | `Err(那个下标)` —— 必须拒绝 |
    ///
    /// # 为什么「目标已被占」必须拒绝
    ///
    /// 那会让两个 `Document` 映射同一个文件：谁保存都覆盖谁，而且撤销历史分叉。
    /// 与 `open_into_window` 里「同一个路径打开两次 → 切过去」是同一条纪律的两面。
    pub fn adopt_renamed_path(
        &mut self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<bool, usize> {
        let Some(index) = self.position_of(from) else {
            return Ok(false);
        };
        if let Some(other) = self.position_of(to) {
            if other != index {
                return Err(other);
            }
            // 同一个缓冲（大小写改名）：只换拼写。
        }
        let buffer = &mut self.buffers[index];
        buffer.set_path(to.to_path_buf());
        // **F4-5（关键）**：`Document` 自己的路径是 `SaveJob` 的写入目标 ——
        // 只改 `Buffer::path` 会让「标签显示新名字、Ctrl+S 写回旧名字」。
        if let Some(doc) = buffer.opened.doc.as_mut() {
            doc.adopt_renamed_file(to.to_path_buf());
        }
        // 监听基线也要换成新路径的指纹，否则下一次 `poll` 会报一次假的外部改动。
        buffer.watch.rebless(to);
        buffer.external = crate::reload::ExternalState::default();
        Ok(true)
    }

    /// 按路径找缓冲（批次 1.2 的「已经打开过就切过去」要用它）。
    #[allow(dead_code)]
    pub fn position_of(&self, path: &std::path::Path) -> Option<usize> {
        // 先按字面（零 IO 的常见路径）。
        if let Some(i) = self.buffers.iter().position(|b| b.path == path) {
            return Some(i);
        }
        // **E05**：同一文件的不同拼写（大小写 / 相对路径 / `..`）。只在字面
        // 不匹配时才付一次 `canonicalize`。
        self.buffers.iter().position(|b| same_path(&b.path, path))
    }

    /// **阶段六批次 5（FR-8.12.3）**：把第 `from` 个缓冲搬到下标 `to`（最终位置）。
    ///
    /// # 语义
    ///
    /// `to` 是**搬完之后**的下标（`0..len`），不是「插到谁前面」。实现用
    /// `remove` + `insert`：`[A,B,C,D]` 的 `move_buffer(0, 2)` 得到
    /// `[B,C,A,D]`。这样拖拽落点（第几个槽位中心右侧）可以直接换算成最终下标。
    ///
    /// # 活动标签跟随的是**文件**，不是下标
    ///
    /// 搬之前记下活动缓冲的路径，搬完按路径重新定位。否则把活动标签拖到右边会
    /// 让用户正在看的文档悄悄变成另一个。
    pub fn move_buffer(&mut self, from: usize, to: usize) -> bool {
        if from >= self.buffers.len() || to >= self.buffers.len() || from == to {
            return false;
        }
        let active_path = self.buffers[self.active].path.clone();
        let buffer = self.buffers.remove(from);
        self.buffers.insert(to.min(self.buffers.len()), buffer);
        self.active = self
            .buffers
            .iter()
            .position(|b| b.path == active_path)
            .unwrap_or(self.active);
        // **切片 F1**：拖完之后把置顶标签重新收拢到最左。
        //
        // 没有置顶标签时这一步是恒等变换（`normalize_pins` 的排列就是原序），
        // 于是 F1 之前那种「拖动重排」的行为一个字节都没变。有了置顶标签之后，
        // 「把它拖到未置顶区」的落点会被夹回置顶段 —— 而不是让「置顶在最左」
        // 这条许诺被一次拖动悄悄打破。
        self.normalize_pins();
        true
    }

    /// **切片 F1**：每个缓冲是否置顶（与 `buffers()` 同序）。
    pub fn pinned_flags(&self) -> Vec<bool> {
        self.buffers.iter().map(|b| b.pinned).collect()
    }

    /// **切片 F1**：置顶 / 取消置顶第 `index` 个标签。
    ///
    /// 返回 `true` 表示状态真的变了（越界或本来就是那个值 → `false`）。
    ///
    /// # 顺序：搬缓冲，而不是另排一份
    ///
    /// 「置顶的固定在标签栏最左」在本项目里就是**缓冲顺序**：`split::Panes::strip_a`
    /// 是缓冲顺序的补集、`strip_b` 是显式表，绘制与命中都从这两个表推下标。于是
    /// 置顶必须搬 `buffers`，否则「点到的第 3 个槽位」与「第 3 个缓冲」会在两条
    /// 路径上各算一次（`tabbar` 模块文档反复强调的那个坑）。
    ///
    /// 落点由 `tabmanage::pin_destination` 算：置顶 → 已有置顶标签之后；
    /// 取消置顶 → 全部置顶标签之后。活动标签跟着**文件**走（`move_buffer` 的语义）。
    pub fn set_pinned(&mut self, index: usize, on: bool) -> bool {
        let Some(buffer) = self.buffers.get(index) else {
            return false;
        };
        if buffer.pinned == on {
            return false;
        }
        let flags = self.pinned_flags();
        let to = crate::tabmanage::pin_destination(&flags, index, on);
        self.buffers[index].pinned = on;
        if to != index && to < self.buffers.len() {
            // `move_buffer` 会顺带 `normalize_pins`（此时分区已经是对的，恒等）。
            let _ = self.move_buffer(index, to);
        }
        true
    }

    /// **切片 F1**：把置顶标签稳定地收拢到最左（其余的保持原顺序）。
    ///
    /// 用**下标排列**而不是按路径重排：无标题缓冲的路径可能是空串，按路径找回
    /// 活动项会挑到另一个无标题缓冲（那是真正的串台）。排列同时把 `active`
    /// 映射到新位置，于是「我正在看的那个文件」在重排前后恒等。
    pub fn normalize_pins(&mut self) {
        let order: Vec<usize> = (0..self.buffers.len()).collect();
        let flags = self.pinned_flags();
        // **判据只有一处**：置顶优先的稳定分区在 `tabmanage::pinned_first` 里定义，
        // 这里只负责把那个排列应用到缓冲与活动下标上。
        let order = crate::tabmanage::pinned_first(&order, &flags);
        let identity = order.iter().copied().eq(0..order.len());
        if identity {
            // 没有置顶标签（或已经收拢好）：一个字节都不动。
            return;
        }
        let new_active = order
            .iter()
            .position(|i| *i == self.active)
            .unwrap_or(self.active);
        let mut slots: Vec<Option<Buffer>> = self.buffers.drain(..).map(Some).collect();
        self.buffers = order
            .iter()
            .map(|i| slots[*i].take().expect("排列必须恰好覆盖每一项"))
            .collect();
        self.active = new_active.min(self.buffers.len().saturating_sub(1));
    }

    /// 切换当前缓冲。
    ///
    /// 返回 `true` 表示**真的换了**（`index` 合法且与当前不同）。
    ///
    /// # 它只写一个 `usize`（I5）
    ///
    /// 这是「切换不丢光标/选区/滚动位置/撤销栈」这条验收的可执行形式：
    /// 本函数体里没有 `buffers` 的 `&mut` 借出，所以它在类型上**不可能**改到
    /// 任何缓冲的内容。越界时返回 `false` 而不夹紧 —— 夹紧会把「调用方传了个
    /// 错下标」变成「悄悄切到另一个文件」。
    pub fn switch_to(&mut self, index: usize) -> bool {
        if index >= self.buffers.len() || index == self.active {
            return false;
        }
        self.active = index;
        self.pending_focus = true;
        true
    }

    /// 切到下一个缓冲（`Ctrl+Tab` 的形状）。只有一个缓冲时返回 `false`。
    ///
    /// 见 [`Documents::cycle_back`] 是它的反向版本；两个函数共用「只有一个缓冲时
    /// 返回 `false`」这一条判据（`Ctrl+Tab` 该不该吞键的唯一依据）。
    pub fn cycle(&mut self) -> bool {
        if self.buffers.len() <= 1 {
            return false;
        }
        let next = (self.active + 1) % self.buffers.len();
        self.switch_to(next)
    }

    /// 切到上一个缓冲（`Ctrl+Shift+Tab` 的形状）。只有一个缓冲时返回 `false`。
    ///
    /// # 为什么它单独一个方法，而不是 `cycle(direction)` 加一个参数
    ///
    /// 因为方向在**键盘**那一侧已经是一个 `bool` 了（`ScrollOp::CycleTab` 的
    /// `forward`）。在这一层再加一个 `bool` 参数，就等于把同一个 `if` 从
    /// `app.rs` 搬到容器里 —— 而容器该回答的是「上一个是谁」，不是「方向该不该
    /// 反过来」。两个方法各自是 4 行，读起来比一个带 `if` 的 6 行更直。
    ///
    /// # 环绕与 `usize` 下溢
    ///
    /// `active == 0` 时 `0 - 1` 会下溢（debug 下 panic、release 下绕到 `usize::MAX`）。
    /// 所以写成 `+ len - 1` 再取模 —— 对一个 `usize` 加一个正整数再取模，
    /// 在 `len ≥ 2` 时不溢出（`active < len`，所以和 `< 2·len ≤ usize::MAX`）。
    pub fn cycle_back(&mut self) -> bool {
        if self.buffers.len() <= 1 {
            return false;
        }
        let prev = (self.active + self.buffers.len() - 1) % self.buffers.len();
        self.switch_to(prev)
    }

    /// 加一个缓冲并**切到它**（「打开另一个文件」的形状）。
    ///
    /// 返回新缓冲的下标。刻意不按路径去重：去重是「打开文件」那条路径的策略
    /// （批次 1.2 的标签栏决定按不按路径复用），容器只负责持有。
    ///
    /// `#[allow(dead_code)]`：本批次生产路径只有 `Documents::single`（一次打开一个
    /// 文件，命令行也只接受一个）。它是 1.2「再打开一个文件」唯一的入口 —— 语义
    /// 已经定好（新缓冲变成 `active`、并置待重建标记），1.2 直接用即可。
    #[allow(dead_code)]
    pub fn push(&mut self, buffer: Buffer) -> usize {
        self.buffers.push(buffer);
        self.active = self.buffers.len() - 1;
        self.pending_focus = true;
        self.active
    }

    /// 换掉当前缓冲（`另存为` / 重新打开这类「同一个槽位换内容」的动作用）。
    ///
    /// `#[allow(dead_code)]`：本批次没有生产调用点（`另存为` 改的是**同一个**
    /// `Buffer` 的 `path` / `Document`，不需要换整个槽位）。留着它是为了让
    /// 1.3 的「重新加载」与 1.2 的「同一路径重新打开」有一个语义已经定好的入口 ——
    /// 删掉它，那两个批次就要各自重新发明一次「替换之后 `active` 指向谁」。
    #[allow(dead_code)]
    pub fn replace_active(&mut self, buffer: Buffer) {
        self.replace_at(self.active, buffer);
    }

    pub fn replace_at(&mut self, index: usize, buffer: Buffer) {
        if let Some(slot) = self.buffers.get_mut(index) {
            *slot = buffer;
        }
    }

    /// 关掉一个缓冲。
    ///
    /// # 两条规则
    ///
    /// 1. **拒绝关掉最后一个**（I1）：真正的「关闭窗口」走 `WM_CLOSE` → `quit_now`，
    ///    不走这里。返回 `false` 而不是 panic：调用方（1.2 的标签栏）可能对
    ///    最后一个标签按关闭键，那时正确的行为是「不动」。
    /// 2. 关掉的若是当前缓冲，`active` 落到**同一个下标**（即原来右边那个）；
    ///    若关掉的是最后一个且它正在被看，则落到新的最后一个（I2）。
    ///
    /// 被关掉的缓冲的 `save_job` / `Document` / `LineIndex` / `Engine` 随 `Buffer`
    /// 一起 `Drop` —— 但**在那之前**先做一步显式释放，见下。
    ///
    /// # 释放（批次 1.3 的实现位置）
    ///
    /// 本函数做**两步**，顺序不能反：
    ///
    /// 1. [`Buffer::release`]：取消并 `join` 那个缓冲**正在跑的后台索引线程**，
    ///    并给保存线程置取消位。这一步是**同步**的，所以本函数返回时那些线程
    ///    已经不在了 —— 「关闭标签释放索引」的可观测那一刻就在这里。
    /// 2. `Vec::remove`：把这个 `Buffer` 从容器里摘掉，它随即 drop，
    ///    连带 `Document`（含映射与撤销栈）、`LineIndex`、`Engine`、`SaveJob`。
    ///
    /// 为什么不能只做第 2 步（1.1 的做法）：`Drop` 的 `join` 是**兜底**，
    /// 它保证「不泄漏」，但不保证「什么时候不泄漏」。对一个刚打开 1 GiB、
    /// 后台还要扫 300 ms 的文件按 `Ctrl+W`，用户会为一次他刚反悔的打开
    /// 等上一个扫描周期 —— 那是本批次要修的东西。
    ///
    /// 为什么第 1 步必须在 `remove` **之前**：`remove` 之后就拿不到那个缓冲了
    /// （除非先把 `Buffer` 从 `Vec` 里 `swap_remove` 出来成一个局部变量，那会让
    /// 「谁负责 drop 它」多出一个出口）。
    ///
    /// `#[allow(dead_code)]`：1.2 的「关闭标签」要调它（还有 `Ctrl+W`）。
    /// 本批次的生产调用点是 `app::close_tab_now`，测试直接拿它做断言。
    #[allow(dead_code)]
    pub fn close(&mut self, index: usize) -> bool {
        if self.buffers.len() <= 1 || index >= self.buffers.len() {
            return false;
        }
        // ① 先放开外部资源（线程）；② 再摘掉，内存由 `Buffer` 的 `Drop` 交还。
        self.buffers[index].release();
        self.buffers.remove(index);
        if self.active >= self.buffers.len() {
            self.active = self.buffers.len() - 1;
        } else if index < self.active {
            // 被关掉的在当前缓冲左边：下标要跟着左移，否则会**悄悄换到下一个文件**。
            self.active -= 1;
        } else if index == self.active {
            // 关掉的就是当前缓冲：原来的「右边那个」现在占了这个下标，
            // 所以 `active` 不用动；但最后一个缓冲被关掉时上面已经夹紧过。
            self.pending_focus = true;
        }
        true
    }

    /// 取走「视口要不要按新 `active` 重建」这个标记（见字段文档）。
    pub fn take_pending_focus(&mut self) -> bool {
        std::mem::take(&mut self.pending_focus)
    }

    /// 标记「视口要按 `active` 重建」（重开文件这类外部改了缓冲内容的场合）。
    ///
    /// `#[allow(dead_code)]`：本批次没有生产调用点（`activate_document` 会自己
    /// `take` 掉标记，`push` / `switch_to` 已经置位）。它是给 1.3 的「重新加载文件」
    /// 用的 —— 那种动作**不切换** `active`，但屏幕必须重建，正是这个标记的语义。
    #[allow(dead_code)]
    pub fn mark_pending_focus(&mut self) {
        self.pending_focus = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_core::StartupTrace;

    /// 造一个真文档缓冲（走**生产**的打开路径：`app::open_file_indexed`）。
    ///
    /// 为什么不用 `Document::open` 手搓：`Buffer` 要的是 `OpenResult`（含首屏视图、
    /// 索引、档位、conformance），而这些东西的全部产出逻辑都在 `open_file_indexed`
    /// 里。用它，测试就在验真实的那条路径。
    ///
    /// 返回的 `TempPath` 由调用方**持有到测试结束**：文件名里带进程内序号，而
    /// `Buffer::file_name()` 拿它做断言，所以文件必须活到那时（`Document` 的映射
    /// 已经建立，但 `recovery` 一类路径仍会 stat 这个路径）。
    fn buffer_from(name: &str, bytes: &[u8]) -> (Buffer, projectdocs_testutil::TempPath) {
        let file = projectdocs_testutil::TempPath::with_ext("shell/documents", name, ".txt", bytes);
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened = crate::app::open_file_indexed(file.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_none(), "打开 {name} 失败：{:?}", opened.error);
        let path = file.path().to_path_buf();
        let editing = Some(crate::app::Editing::for_test(0));
        (Buffer::new(opened, editing, path), file)
    }

    /// 只取缓冲，把临时文件挂在一个静态清单上（测试结束才删）。
    ///
    /// 单独一个函数是为了让测试体读起来是「打开三个文件」而不是「记三个 guard」。
    /// 清单本身不清理也没关系：`TempPath` 的 Drop 才是删文件的那一步，而进程退出
    /// 时 `.pdc-tmp/` 由 `run.ps1 -Verify` 统一清（见 `testutil` 的模块文档）。
    fn buf(name: &str, bytes: &[u8]) -> Buffer {
        let (b, file) = buffer_from(name, bytes);
        GUARDS.with(|g| g.borrow_mut().push(file));
        b
    }

    thread_local! {
        /// 活到测试线程结束的临时文件（见 [`buf`]）。
        static GUARDS: std::cell::RefCell<Vec<projectdocs_testutil::TempPath>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// 造一个**真实 1 GiB** 的临时文件并打开它（只在重测试里用）。
    ///
    /// # 为什么不用 `benchdata/s1g.bin`
    ///
    /// 因为它是**基准的输入**，而这条测试会往里写（保存）。第一次实现真的用它，
    /// 一次「造红」实验就把那个 1 GiB 文件写大了 3 字节 —— 后面所有读 `s1g.bin`
    /// 的基准都跟着偏。测试**绝不能**写基准输入，所以这里造一份自己的。
    ///
    /// 造 1 GiB 要几十毫秒（顺序写），比读一次基准文件更慢 —— 但它是隔离的。
    fn gib_buffer(name: &str) -> Buffer {
        gib_buffer_with(name, true)
    }

    /// [`gib_buffer`] 的完整版：`index_enabled == false` 时那份 1 GiB 不建索引。
    ///
    /// 1.3 的释放测试需要一个**必定走后台**的索引（侧车不存在 → 未命中 →
    /// `BackgroundIndex::spawn`），所以那份必须 `index_enabled = true`；
    /// 而「1 GiB 与 8 MiB 同开」的隔离测试要的是**切换时不重建**，索引开与不开
    /// 都成立，用 `false` 省掉一次 300 ms 的扫描（它跑在后台线程上，但仍会与
    /// 主线程抢页缓存）。
    fn gib_buffer_with(name: &str, index_enabled: bool) -> Buffer {
        use std::io::Write;
        let file = projectdocs_testutil::TempPath::with_ext("shell/documents", name, ".bin", b"");
        // 与 `gen` 基准同一个进制：`abcdefghij` 填充 + 每 120 字节一个 `\n`，
        // 这样它和 `benchdata/s1g.bin` 是**同一种**文件（行数、行宽、内容都可比）。
        let path = file.path().to_path_buf();
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .expect("建 1 GiB 测试文件失败");
            let mut chunk = Vec::with_capacity(1 << 20);
            while chunk.len() < (1 << 20) {
                chunk.extend_from_slice(b"abcdefghij");
                if chunk.len() % 120 < 10 {
                    chunk.push(b'\n');
                }
            }
            chunk.truncate(1 << 20);
            let full = (1usize << 30) / chunk.len();
            for _ in 0..full {
                f.write_all(&chunk).expect("写 1 GiB 测试文件失败");
            }
            // 余数补齐到正好 1 GiB。
            let written = chunk.len() * full;
            if written < 1 << 30 {
                f.write_all(&vec![b'x'; (1 << 30) - written]).unwrap();
            }
            f.flush().unwrap();
        }
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            1 << 30,
            "测试文件必须正好 1 GiB"
        );
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened = crate::app::open_file_indexed(
            path.to_str().unwrap(),
            false,
            10,
            index_enabled,
            None,
            &mut trace,
        );
        assert!(opened.error.is_none(), "{:?}", opened.error);
        GUARDS.with(|g| g.borrow_mut().push(file));
        Buffer::new(opened, Some(crate::app::Editing::for_test(0)), path)
    }

    /// 一个 `Documents` 里所有缓冲的「内容指纹」：路径 + 字节数 + dirty + 撤销深度。
    ///
    /// 互不干扰的判据就是它前后一致 —— 比逐个字段断言更难写漏。
    fn fingerprint(docs: &Documents) -> Vec<(String, u64, bool, usize)> {
        docs.buffers()
            .iter()
            .map(|b| (b.path().display().to_string(), b.len(), b.is_dirty(), b.doc().map(|d| d.undo_depth()).unwrap_or(0)))
            .collect()
    }

    // ══════════════════════════════════════════════════════════════════
    // PLAN §3 的验收标准：**同开 5 个文件（含 1 GiB），编辑 / 撤销 / 保存互不干扰**
    // ══════════════════════════════════════════════════════════════════
    //
    // # 它怎么才会红（设计这条测试时先想清楚的东西）
    //
    // | 若实现错成 | 哪一条断言先红 |
    // |---|---|
    // | 五个缓冲共享一个撤销栈 | 第 2/4 个的 `undo` 会撤掉别人的字 → 长度断言红 |
    // | `push` 写成覆盖而不是追加 / `switch_to` 不改 `active` | 长度断言红（实测见下）|
    // | 保存写错对象（拿 `active` 而不是各自的缓冲） | 落盘内容与被标干净的那个对不上 |
    // | 1 GiB 的映射被别的缓冲重开映射覆盖 | 读回的前 16 字节不是它自己的标记 |
    // | 切换时偷偷改了某个缓冲 | 「切换前后指纹相等」那两条测试红 |
    //
    // **这两条红法都实测过**（本批次提交前的造红实验）：
    //   ① 把 `active_mut` 改成永远返回 `buffers[0]`（= 共用一个文档）→ 第一处
    //      长度断言 `left: 1073741827, right: 1073741824`；
    //   ② 把 `switch_to` 里的 `self.active = index;` 删掉（= 切换无效）→ 同上。
    // 两次都恰好停在 `assert_eq!(b.len(), …)` 那一行。
    //
    // # 为什么用**自己的** 1 GiB 临时文件，而不是 `benchdata/s1g.bin`
    //
    // 因为这条测试会往里写（保存）。第一次的实现读了基准文件，一次造红实验就把它
    // 写大了 3 字节，后面所有读它的基准都跟着偏 —— 测试绝不能写基准输入。
    // `gib_buffer` 造一份自己的（内容与 `benchdata/s1g.bin` **同构**：同样 120 列、
    // 同样 `abcdefghij` 填充，所以行数/行宽这些前提是一样的）。
    //
    // 8 秒的代价主要在两件事：造 1 GiB（顺序写）+ 五个文档各自的首屏排版。
    // 这条是 PLAN 的验收标准，所以它**常驻**而不是 `#[ignore]`。
    #[test]
    fn move_buffer_reorders_files_and_keeps_the_active_document() {
        let mut docs = Documents::single(buf("move-a", b"aaa\n"));
        for (name, bytes) in [
            ("move-b", b"bbb\n".as_slice()),
            ("move-c", b"ccc\n".as_slice()),
            ("move-d", b"ddd\n".as_slice()),
            ("move-e", b"eee\n".as_slice()),
        ] {
            docs.push(buf(name, bytes));
        }
        docs.switch_to(2);
        let active = docs.active().unwrap().path().to_path_buf();
        let before: Vec<_> = docs
            .buffers()
            .iter()
            .map(|b| b.path().to_path_buf())
            .collect();
        assert!(docs.move_buffer(0, 3), "0 → 3 必须真的搬");
        let after: Vec<_> = docs
            .buffers()
            .iter()
            .map(|b| b.path().to_path_buf())
            .collect();
        assert_eq!(
            after,
            vec![
                before[1].clone(),
                before[2].clone(),
                before[3].clone(),
                before[0].clone(),
                before[4].clone()
            ]
        );
        assert_eq!(docs.active().unwrap().path(), active.as_path(), "活动文件不能变");
        // 每个缓冲的内容仍跟着文件走。
        for (i, b) in docs.buffers_mut().iter_mut().enumerate() {
            let name = after[i].file_name().unwrap().to_string_lossy().into_owned();
            let expected: &[u8] = if name.contains("move-a") {
                b"aaa\n"
            } else if name.contains("move-b") {
                b"bbb\n"
            } else if name.contains("move-c") {
                b"ccc\n"
            } else if name.contains("move-d") {
                b"ddd\n"
            } else {
                b"eee\n"
            };
            assert_eq!(
                b.doc_mut().unwrap().read_range(0, 8).unwrap(),
                expected,
                "第 {i} 个内容错位"
            );
        }
    }

    #[test]
    fn five_documents_edit_undo_and_save_independently() {
        let small: [&[u8]; 4] = [
            b"alpha\nsecond\nthird\n",
            b"bravo\nsecond\nthird\n",
            b"charlie\nsecond\nthird\n",
            b"delta\nsecond\nthird\n",
        ];
        let mut docs = Documents::single(buf("five-0", small[0]));
        for (i, bytes) in small.iter().enumerate().skip(1) {
            let b = buf(
                if i == 1 { "five-1" } else if i == 2 { "five-2" } else { "five-3" },
                bytes,
            );
            docs.push(b);
        }
        // 第 5 个是**真的** 1 GiB 文件（自己的临时文件，见上面的理由）。
        docs.push(gib_buffer("five-4-gib"));
        assert_eq!(docs.len(), 5, "同开 5 个");
        assert_eq!(docs.active_index(), 4, "停在最后一个（1 GiB）");

        // ── ① 各自编辑：每个人的内容只由它自己那一笔决定 ────────────────
        let lengths_before: Vec<u64> = docs.buffers().iter().map(|b| b.len()).collect();
        for i in 0..5 {
            docs.switch_to(i);
            let doc = docs.active_mut().unwrap().doc_mut().unwrap();
            // 每个文档插一个只属于它的标记。1 GiB 那份只插 4 字节 —— 不要去碰全文。
            let mark = format!("<{i}>");
            doc.insert(0, mark.as_bytes()).unwrap();
            doc.end_edit();
        }
        for i in 0..5 {
            let b = &docs.buffers()[i];
            assert_eq!(
                b.len(),
                lengths_before[i] + format!("<{i}>").len() as u64,
                "第 {i} 个文档只该多的它自己的标记"
            );
            assert!(b.is_dirty(), "第 {i} 个编辑过，必须 dirty");
            assert_eq!(b.doc().unwrap().undo_depth(), 1, "第 {i} 个只有一笔撤销");
        }

        // ── ② 各自撤销：只作用在自己那一份上 ────────────────────────────
        for i in [1usize, 3] {
            docs.switch_to(i);
            docs.active_mut().unwrap().doc_mut().unwrap().undo().unwrap();
            docs.active_mut().unwrap().doc_mut().unwrap().end_edit();
        }
        for i in 0..5 {
            let b = &docs.buffers()[i];
            if i == 1 || i == 3 {
                assert_eq!(b.len(), lengths_before[i], "第 {i} 个撤销后回到原长");
                assert!(!b.is_dirty(), "第 {i} 个撤销回到原点是干净的");
                assert_eq!(b.doc().unwrap().undo_depth(), 0);
                assert_eq!(b.doc().unwrap().redo_depth(), 1, "撤销可以重做");
            } else {
                assert_eq!(
                    b.len(),
                    lengths_before[i] + format!("<{i}>").len() as u64,
                    "第 {i} 个没被别人的撤销动过"
                );
                assert!(b.is_dirty());
                assert_eq!(b.doc().unwrap().undo_depth(), 1);
            }
        }

        // ── ③ 各自保存：写出去的是它自己那份内容 ────────────────────────
        let mut saved: Vec<(usize, std::path::PathBuf)> = Vec::new();
        for i in [0usize, 2, 4] {
            docs.switch_to(i);
            let doc = docs.active_mut().unwrap().doc_mut().unwrap();
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let mut progress = |_: &projectdocs_core::SaveReport| {};
            projectdocs_core::save(doc, Default::default(), &cancel, &mut progress)
                .unwrap_or_else(|e| panic!("第 {i} 个保存失败：{e}"));
            let path = docs.buffers()[i].path().to_path_buf();
            saved.push((i, path));
        }
        for (i, path) in &saved {
            assert!(!docs.buffers()[*i].is_dirty(), "第 {i} 个保存后必须干净");
            let head = std::fs::read(path).expect("落盘文件必须存在");
            let want = format!("<{i}>");
            assert!(
                head.starts_with(want.as_bytes()),
                "第 {i} 个文件的开头必须是它自己的标记，实际 {:?}",
                &head[..head.len().min(8)]
            );
        }
        // 没保存的那两个：仍然 dirty，且**没有**被上面三次保存波及。
        for i in [1usize, 3] {
            assert!(!docs.buffers()[i].is_dirty(), "第 {i} 个撤销过，本来就干净");
            assert!(docs.buffers()[i].doc().unwrap().redo_depth() == 1);
        }

        // ── ④ 1 GiB 与 8 MiB 同开：两个映射各自有效 ────────────────────
        //
        // 判据是「各自读回自己的字节」—— 这直接证明「第二个缓冲的 open 没有把
        // 第一个的映射换掉」。索引的持有关系同样是每缓冲一份（`Buffer::index`）。
        //
        // 只读前 16 字节：1 GiB 的全文读是几百毫秒，而这里要证明的是**映射指向谁**，
        // 前几个字节就够（`read_range` 跨窗口的行为已由 core 自己的测试钉住）。
        //
        // 读要 `&mut`（`read_range` 会推进映射窗口），所以借的是 `buffers_mut()`
        // 而不是 `buffers()`：这正是「每缓冲一个 Document」在借用上的样子。
        let head_big = docs.buffers_mut()[4]
            .doc_mut()
            .unwrap()
            .read_range(0, 16)
            .expect("1 GiB 那份必须可读");
        assert_eq!(head_big.len(), 16);
        assert!(
            String::from_utf8_lossy(&head_big).starts_with("<4>"),
            "1 GiB 那份的开头必须是它自己的标记，实际 {:?}",
            String::from_utf8_lossy(&head_big)
        );
        // 小文件们的内容没有被 1 GiB 的映射顶掉。
        let head0 = docs.buffers_mut()[0]
            .doc_mut()
            .unwrap()
            .read_range(0, 3)
            .unwrap();
        assert_eq!(&head0, b"<0>");
        // 索引：每缓冲一份，1 GiB 有自己的（这条打开时带 index_enabled=true）。
        for (i, b) in docs.buffers().iter().enumerate() {
            assert!(
                matches!(b.index(), crate::app::IndexState::Disabled)
                    || matches!(b.index(), crate::app::IndexState::Ready(_))
                    || matches!(b.index(), crate::app::IndexState::Building(_)),
                "第 {i} 个的索引状态必须是三种之一"
            );
        }
    }

    #[test]
    fn single_document_is_active_at_zero() {
        let docs = Documents::single(buf("single", b"alpha\nbeta\n"));
        assert_eq!(docs.len(), 1);
        assert_eq!(docs.active_index(), 0);
        assert!(!docs.is_empty(), "I1：容器永不为空");
        let b = docs.active().expect("I1");
        assert!(b.file_name().starts_with("single-"), "{}", b.file_name());
        assert!(b.file_name().ends_with(".txt"));
        assert!(b.doc().is_some());
        assert!(!b.is_dirty());
        assert!(!docs.pending_focus, "单文档建法不该要求重建视口");
    }

    #[test]
    fn switch_only_moves_the_index_and_leaves_every_buffer_alone() {
        // I5 的可执行形式：切过去再切回来，每个缓冲的内容指纹必须逐字节一致。
        let mut docs = Documents::single(buf("sw-a", b"aaaaaaaaaa\n"));
        docs.push(buf("sw-b", b"bbbbbbbbbb\n"));
        docs.push(buf("sw-c", b"cccccccccc\n"));
        assert_eq!(docs.active_index(), 2, "push 之后停在新的那一个");

        let before = fingerprint(&docs);
        assert!(docs.switch_to(0));
        assert!(docs.active().unwrap().file_name().starts_with("sw-a-"));
        assert!(docs.switch_to(2));
        assert!(docs.active().unwrap().file_name().starts_with("sw-c-"));
        assert!(!docs.switch_to(2), "切到同一个不算切换");
        assert!(!docs.switch_to(99), "越界不夹紧（I6）");
        assert_eq!(docs.active_index(), 2);
        assert_eq!(fingerprint(&docs), before, "切换不得改动任何缓冲");
    }

    #[test]
    fn switching_back_keeps_the_edits_of_the_previous_document() {
        // 这条钉的是「切走再切回来，之前的编辑还在，且**只有**它变了」。
        let a = buf("keep-a", b"first\nsecond\n");
        let b = buf("keep-b", b"other\nfile\n");
        let len_a = a.len();
        let len_b = b.len();
        let mut docs = Documents::single(a);
        docs.push(b);

        docs.switch_to(0);
        {
            let doc = docs.active_mut().unwrap().doc_mut().unwrap();
            doc.insert(0, b"XY").unwrap();
            doc.end_edit();
        }
        assert!(docs.active().unwrap().is_dirty());

        docs.switch_to(1);
        assert!(!docs.active().unwrap().is_dirty(), "另一个文档不该被弄脏");
        assert_eq!(docs.active().unwrap().len(), len_b);

        docs.switch_to(0);
        let back = docs.active().unwrap();
        assert!(back.is_dirty());
        // A 自己的长度 + 2（插进去的 `XY`）。这里必须用 A 的长度做基准 ——
        // 第一版写成了 `len_b + 2`，两个文件恰好不等长，测试当场就红了
        // （这正是「断言必须钉在**它自己**的那个数上」的一个实例）。
        assert_eq!(back.len(), len_a + 2, "编辑过的文档长度必须还是编辑后的");
        assert_eq!(back.doc().unwrap().undo_depth(), 1);
    }

    #[test]
    fn closing_one_document_leaves_the_others_untouched() {
        // 关掉中间那个：其余两个的内容与顺序都不变，而且 `active` 不会**悄悄跳到别处**。
        let mut docs = Documents::single(buf("close-a", b"a\n"));
        docs.push(buf("close-b", b"b\n"));
        docs.push(buf("close-c", b"c\n"));
        docs.switch_to(1); // 停在 b
        let before = fingerprint(&docs);
        assert_eq!(before.len(), 3);

        assert!(docs.close(1), "关掉当前缓冲应成功");
        // 剩下的两个凭指纹与关之前完全相同（除了「b 没了」这件事）。
        let after = fingerprint(&docs);
        assert_eq!(after, vec![before[0].clone(), before[2].clone()]);
        assert!(after[0].0.contains("close-a-"));
        assert!(after[1].0.contains("close-c-"));
        // 关掉当前（下标 1）之后，原来的「右边那个」占了下标 1 —— 用户看到的是 c。
        assert_eq!(docs.active_index(), 1);
        assert!(docs.active().unwrap().file_name().starts_with("close-c-"));
    }

    #[test]
    fn closing_a_buffer_on_the_left_shifts_the_active_index() {
        // 关掉当前缓冲**左边**的一个：`active` 必须左移，否则用户会悄悄看到另一个文件。
        let mut docs = Documents::single(buf("left-a", b"a\n"));
        docs.push(buf("left-b", b"b\n"));
        docs.push(buf("left-c", b"c\n"));
        docs.switch_to(2); // 停在 c
        let current = docs.active().unwrap().path().to_path_buf();
        assert!(docs.close(0));
        assert_eq!(docs.active_index(), 1);
        assert_eq!(
            docs.active().unwrap().path(),
            current.as_path(),
            "关掉左边的缓冲之后，当前缓冲不能变"
        );
    }

    #[test]
    fn the_last_document_cannot_be_closed() {
        // I1：容器永不为空。「关掉最后一个标签」要走关窗那条路，不走这里。
        let mut docs = Documents::single(buf("last", b"x\n"));
        assert!(!docs.close(0), "最后一个缓冲不能被关掉");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs.active_index(), 0);
    }

    #[test]
    fn cycle_wraps_and_needs_more_than_one_buffer() {
        let mut solo = Documents::single(buf("solo", b"x\n"));
        assert!(!solo.cycle(), "只有一个缓冲时不循环（1.2 要据此决定 Ctrl+Tab 是否吞键）");

        let mut docs = Documents::single(buf("cyc-a", b"a\n"));
        docs.push(buf("cyc-b", b"b\n"));
        docs.switch_to(0);
        assert!(docs.cycle());
        assert_eq!(docs.active_index(), 1);
        assert!(docs.cycle(), "1 → 0 要绕回来");
        assert_eq!(docs.active_index(), 0);
    }

    #[test]
    fn same_file_different_case_reuses_buffer() {
        // **E05**：同一路径换大小写不再开第二个标签。
        let b = buf("e05-case", b"x\n");
        let upper = b.path().to_string_lossy().to_uppercase();
        let docs = Documents::single(b);
        assert_eq!(
            docs.position_of(std::path::Path::new(&upper)),
            Some(0),
            "大小写不同的同一路径必须命中"
        );
    }

    #[test]
    fn position_of_finds_buffers_by_full_path() {
        let b1 = buf("pos-a", b"a\n");
        let first = b1.path().to_path_buf();
        let mut docs = Documents::single(b1);
        docs.push(buf("pos-b", b"b\n"));
        assert_eq!(docs.position_of(&first), Some(0));
        assert_eq!(
            docs.position_of(std::path::Path::new("F:\\definitely\\not\\here.txt")),
            None
        );
    }

    #[test]
    fn pending_focus_is_raised_by_every_switch_and_consumed_once() {
        // 批次 1.2 的接线点：切换之后视口必须重建一次，且**只**重建一次。
        let mut docs = Documents::single(buf("pf-a", b"a\n"));
        docs.push(buf("pf-b", b"b\n"));
        assert!(docs.take_pending_focus(), "push 之后要重建");
        assert!(!docs.take_pending_focus(), "标记是一次性的");

        assert!(docs.switch_to(0));
        assert!(docs.take_pending_focus());
        assert!(!docs.take_pending_focus());
        assert!(!docs.switch_to(0), "没有切换就没有标记");
        assert!(!docs.take_pending_focus());
    }

    /// **F4-5**：改名之后缓冲改认新路径 —— 三种情形各一条断言。
    #[test]
    fn adopting_a_renamed_path_moves_the_buffer_and_refuses_occupied_targets() {
        let a = buf("rename-from", b"a\n");
        let a_path = a.path().to_path_buf();
        let mut docs = Documents::single(a);
        let new_path = a_path.with_file_name("rename-to.txt");

        // 目标空闲：缓冲改认新路径，短名跟着换。
        assert_eq!(docs.adopt_renamed_path(&a_path, &new_path), Ok(true));
        assert_eq!(docs.active().unwrap().path(), new_path.as_path());
        assert_eq!(docs.active().unwrap().file_name(), "rename-to.txt");
        assert!(docs.position_of(&a_path).is_none(), "旧路径不再属于任何缓冲");

        // 目标被另一个缓冲占着：拒绝，并指出是哪一个。
        let other = buf("rename-other", b"b\n");
        let other_path = other.path().to_path_buf();
        let occupied = docs.push(other);
        let free = docs.active_index();
        assert_eq!(
            docs.adopt_renamed_path(&new_path, &other_path),
            Err(occupied),
            "目标已被第 {occupied} 个缓冲占着"
        );
        assert_eq!(
            docs.active_index(),
            free,
            "拒绝时不该改动任何东西（连活动下标都不动）"
        );

        // 没有缓冲指向源：什么都不做（树里改名一个没打开的文件）。
        assert_eq!(
            docs.adopt_renamed_path(
                std::path::Path::new("F:\\nowhere\\nobody.txt"),
                std::path::Path::new("F:\\nowhere\\somebody.txt")
            ),
            Ok(false)
        );
    }

    #[test]
    fn set_path_renames_the_buffer_and_its_short_name() {
        // 另存为之后：短名与全路径一起换（状态栏与标题都从这里读）。
        let mut b = buf("rename-me", b"x\n");
        let target = std::path::PathBuf::from("F:\\out\\renamed.txt");
        b.set_path(target.clone());
        assert_eq!(b.path(), target.as_path());
        assert_eq!(b.file_name(), "renamed.txt");
    }

    #[test]
    fn a_failed_open_is_still_a_buffer() {
        // 打开失败也要能进容器：窗口照常显示，正文区显示原因（R1 的行为）。
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let absent = projectdocs_testutil::TempPath::missing("shell/documents", "absent");
        let opened = crate::app::open_file_indexed(absent.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_some());
        let b = Buffer::new(opened, None, std::path::PathBuf::from(absent.str()));
        let docs = Documents::single(b);
        let b = docs.active().unwrap();
        assert!(b.doc().is_none());
        assert!(b.error().is_some());
        assert!(!b.is_dirty());
        assert_eq!(b.len(), 0);
    }

    // ══════════════════════════════════════════════════════════════════
    // 批次 1.3（PLAN §3 第 3 项）：关闭标签释放索引 / 1 GiB 与 8 MiB 同开不叠加失控
    // ══════════════════════════════════════════════════════════════════
    //
    // # 为什么这三条用**结构性断言**而不是 RSS
    //
    // 见 `research/phase-3/RESULTS-1.3.md` §3.2。一句话：mmap 的 1 GiB 窗口只占
    // 地址空间，驻留页随页缓存与工作集裁剪上下浮动（本机同一进程连测两次的
    // WorkingSet 差 30–60 MB），而这里要分辨的差异是「有没有多一份 Document /
    // 有没有重建一次索引」—— 后者的可观测形式是**指针变没变、Arc 计数变没变**，
    // 它们是确定的、与系统状态无关的。RSS 做不到这一点。

    /// 「关闭标签时，那个缓冲的后台索引任务在 `close` 返回前被**主动释放**了」。
    ///
    /// # 判据：`released` 标志（`cancel` + `join` 都走完了）
    ///
    /// 这是本批次唯一「关闭标签释放索引」的可观测证据，而不是「结构体被 drop 了」。
    /// 两条路径的差别就在这里：
    ///
    /// | 实现 | `released` |
    /// |---|---|
    /// | `Documents::close` 先 `Buffer::release()` 再 `remove`（本批次） | **`true`** |
    /// | `close` 只 `remove`，让 `Buffer` 的 `Drop` 兜底（1.1 的行为） | **`false`** |
    ///
    /// 为什么不是「看耗时」或「看 `handle` 还在不在」：
    ///
    /// - **耗时**：取消之后线程只等一个 4 MiB 步，但**不取消**时它要扫完 1 GiB ——
    ///   而 1 GiB 在页缓存热了之后只要 30–80 ms。第一次实现正是用「< 100 ms」
    ///   当判据，造红实验（删掉 `release()`）**照样绿** —— 那是一条假断言。
    ///   现在改成读标志，造红时必然红。
    /// - **`handle`**：两条路径都会把它取走，区分不了。
    ///
    /// # 它怎么才会红（实测）
    ///
    /// 删掉 `Documents::close` 里的 `self.buffers[index].release()` →
    /// `released` 保持 `false` → 断言红。已做过这次造红实验。
    #[test]
    fn closing_a_tab_cancels_its_running_index_before_returning() {
        // 1 GiB 的临时文件 + 侧车不存在 → 打开必定走 `BackgroundIndex::spawn`。
        let gib = gib_buffer("release-gib");
        // 前置条件 ①：它真的在后台建（而不是侧车命中）。
        assert!(
            gib.opened.index.is_building(),
            "1 GiB 首次打开必须走后台索引（侧车应当不存在）"
        );
        // 前置条件 ②：后台任务挂着，且**还没**被主动释放。
        let before = crate::app::index_probe(&gib);
        assert!(before.attached, "后台索引必须挂着一个线程：{before:?}");
        assert!(!before.released, "刚打开时不应当是「已释放」：{before:?}");

        let mut docs = Documents::single(buf("release-small", b"tiny\n"));
        docs.push(gib);

        // 取出那个 `Arc<AtomicBool>` 的观察句柄 —— `Buffer` 一被 remove 就拿不到了。
        // 这是测试唯一需要的「提前抓一份」：它持有的是标志本身（`Arc`），不是缓冲。
        let released_flag = docs.buffers()[1]
            .opened
            .index
            .release_flag()
            .expect("Building 一定带着释放标志");

        // 关闭那个 1 GiB 的缓冲（`active` 现在指着它）。
        assert!(docs.close(1), "应该关得掉");
        assert_eq!(docs.len(), 1);

        // 断言 ①（核心）：关闭**主动**释放了后台任务。
        assert!(
            released_flag.load(std::sync::atomic::Ordering::Acquire),
            "关闭标签必须主动释放后台索引（cancel + join），而不是留给 Drop 兜底"
        );
        // 断言 ②：内容层面的释放 —— 容器里不再有那个文件。
        assert!(
            !docs.buffers()[0]
                .path()
                .to_string_lossy()
                .contains("release-gib"),
            "剩下的是小文件，不是 1 GiB 那个"
        );
        // 断言 ③：容器里没有任何缓冲还在后台建索引。
        assert!(
            !docs.buffers().iter().any(|b| b.opened.index.is_building()),
            "关闭之后容器里不该还有在建的索引"
        );
    }

    /// 同一文件句柄的持有数：关闭一个缓冲必须把它贡献的引用**全部**还回去。
    ///
    /// # 为什么两个缓冲各自 `File::open`（而不是共享一个 `Arc<File>`）
    ///
    /// `SegmentedMap::open_with_window` 每个 `Document` 各 `File::open` 一次，
    /// 于是同一个文件被两个标签打开时，进程里有两个 `Arc<File>` 计数器
    /// （各自 count = 1 起）。这条测试用的是**两个不同的文件**，但断言的是同一件事：
    /// 每个缓冲的计数回去之后**互相独立**，谁也不欠谁。
    ///
    /// # 它怎么才会红
    ///
    /// | 造红方式 | 哪一条断言先红 |
    /// |---|---|
    /// | `Documents::close` 里把 `remove` 换成 `mem::forget` / `ManuallyDrop` | `after == base + 1`（计数没回落）|
    /// | `open_file_indexed` 把映射缓存到一个全局池里 | 关掉之后计数不下 → 第一条红 |
    /// | `Buffer::new` clone 了上一个缓冲的 `Document` | 两个缓冲的计数在关闭前就相互串了 → 第二条红 |
    #[test]
    fn closing_a_tab_gives_back_every_file_reference() {
        // 两个独立的打开（各自的 `Arc<File>`，各自 count = 1）。
        let a = buf("refs-a", b"alpha\n");
        let b = buf("refs-b", b"bravo\n");

        // 两条都应当是 1：没有任何 `SegmentReader` 在外面（索引已关、没在保存）。
        assert_eq!(crate::app::file_refs(&a), Some(1), "刚打开的缓冲只该有一个持有者");
        assert_eq!(crate::app::file_refs(&b), Some(1), "另一个同理");

        let mut docs = Documents::single(a);
        docs.push(b);
        // 关掉 0 号：它自己的引用全部还回去，1 号（现在是 0 号）一根毛都不少。
        assert!(docs.close(0));
        assert_eq!(docs.len(), 1);
        assert_eq!(
            crate::app::file_refs(&docs.buffers()[0]),
            Some(1),
            "关掉的是别人，剩下的缓冲不该少一个持有者"
        );
        assert!(
            docs.buffers()[0].path().to_string_lossy().contains("refs-b"),
            "剩下的是 refs-b"
        );
    }

    /// **PLAN 的验收标准**：1 GiB 与 8 MiB 同开，来回切 20 次，
    /// 任何「重建索引 / clone 文档 / 多出持有」都留不下痕迹。
    ///
    /// # 「不叠加失控」在这里被翻译成三条确定性的断言
    ///
    /// | 失控的形式 | 本测试用什么抓 |
    /// |---|---|
    /// | 切标签时**重建索引** | 每个缓冲的 `LineIndex` **地址**（`index_probe().addr`）在切换前后必须逐位相同 |
    /// | 切换时**clone 一份 `Document`** | 每个缓冲的 `Arc<File>` 计数不变（clone 会 +1），且 `len()` / `undo_depth()` / `piece_count()` 不变 |
    /// | 每次切换多**一个** `highlight::Engine` | 结构性保证：`engine` 是 `Buffer` 的字段、没有跨缓冲别名（`documents.rs` 里没有 `Rc`/`Arc`/`static`），**不由本测试断言**（见下）|
    ///
    /// 它怎么才会红（可造）：
    /// - 把 `rebuild_after_switch` 里的「不重排」改成「重排」→ 索引指针变；
    /// - 把 `Documents::switch_to` 改成 `*self = Self::single(自建副本)` → 地址全变；
    /// - 在 `switch_to` 里 `let _copy = buffers[i].clone()` 式地复制 → `Arc` 计数变。
    ///
    /// # 它测不到的那一条（如实写下）
    ///
    /// 「多出一个 `highlight::Engine`」**不在**本测试的断言里：`Engine` 是在
    /// `refresh_highlight` 里建的，而那需要 `HWND`（测试里没有窗口）。这条风险
    /// 在本项目里由类型系统挡着 —— `engine` 是 `Buffer` 的字段，没有任何代码
    /// 把它搬出去。把这条写清楚比写一句「也已验证」重要：后者是假话。
    ///
    /// # 8 MiB 那份为什么不开索引
    ///
    /// 见 `gib_buffer_with` 的文档：这条测的是「切换不重建」，索引开不开都一样；
    /// 不开省掉一次后台扫描（它虽然不阻塞首帧，但会和这里抢页缓存）。
    #[test]
    fn switching_between_a_gib_and_a_mib_does_not_rebuild_anything() {
        let gib = gib_buffer_with("iso-gib", false);
        let mib = buf("iso-8m", &eight_mib_text());
        let mut docs = Documents::single(gib);
        docs.push(mib);
        assert_eq!(docs.len(), 2);

        // 基线：每个缓冲的「身份」。
        let id_before: Vec<_> = docs
            .buffers()
            .iter()
            .map(|b| {
                (
                    crate::app::index_probe(b),
                    crate::app::file_refs(b),
                    b.len(),
                    b.doc().unwrap().piece_count(),
                )
            })
            .collect();
        assert_eq!(id_before[0].1, Some(1), "1 GiB 的映射只该有一个持有者");
        assert_eq!(id_before[1].1, Some(1), "8 MiB 的映射只该有一个持有者");

        // 来回切 20 次。`target = round % 2` 让第 0 次切到 0 号（从 1 号出发），
        // 第 19 次切到 1 号 —— 所以 20 次之后停在下标 1。
        for round in 0..20 {
            let target = round % 2;
            assert!(docs.switch_to(target), "第 {round} 次切换应当成功");
            let now: Vec<_> = docs
                .buffers()
                .iter()
                .map(|b| {
                    (
                        crate::app::index_probe(b),
                        crate::app::file_refs(b),
                        b.len(),
                        b.doc().unwrap().piece_count(),
                    )
                })
                .collect();
            assert_eq!(
                now, id_before,
                "第 {round} 次切换改动了某个缓冲的身份（索引指针 / 持有数 / 长度 / 片段数）"
            );
        }
        assert_eq!(docs.active_index(), 19 % 2, "20 次之后的下标就是最后一次的目标");

        // 1 GiB 那份的内容没有被 8 MiB 那份顶掉：读前 16 字节仍是它自己的。
        let head = docs.buffers_mut()[0]
            .doc_mut()
            .unwrap()
            .read_range(0, 16)
            .expect("1 GiB 必须可读");
        assert_eq!(&head, b"abcdefghijabcdef", "1 GiB 的前 16 字节");
        // 8 MiB 那份同理。
        let head8 = docs.buffers_mut()[1]
            .doc_mut()
            .unwrap()
            .read_range(0, 8)
            .unwrap();
        assert_eq!(&head8, b"eight-mb", "8 MiB 的前 8 字节");
    }

    /// 打开第二个文件**不会**动到第一个的映射（这是 1.1 最容易被写错的一处）。
    ///
    /// 它怎么才会红：若 `open_file_indexed` / `Buffer::new` 用了某个全局的
    /// 「当前映射器」，第二个文件的 `File::open` 会把第一个的句柄换掉 ——
    /// 那时第一个的计数会变成 0（它自己的 `Arc` 被替换）或内容读回的是第二个文件。
    #[test]
    fn opening_a_second_file_does_not_touch_the_first_files_mapping() {
        let a = buf("map-a", b"AAAA-first-file\n");
        let refs_a = crate::app::file_refs(&a);
        assert_eq!(refs_a, Some(1));
        let mut docs = Documents::single(a);
        // 打开第二个（一个不同的小文件）。
        docs.push(buf("map-b", b"BBBB-second-file\n"));
        // 第一个的计数与内容都没变。
        assert_eq!(
            crate::app::file_refs(&docs.buffers()[0]),
            refs_a,
            "开第二个文件不该改变第一个的持有数"
        );
        let head = docs.buffers_mut()[0]
            .doc_mut()
            .unwrap()
            .read_range(0, 4)
            .unwrap();
        assert_eq!(&head, b"AAAA", "第一个缓冲读回的必须是它自己的字节");
        let head = docs.buffers_mut()[1]
            .doc_mut()
            .unwrap()
            .read_range(0, 4)
            .unwrap();
        assert_eq!(&head, b"BBBB", "第二个缓冲读回的必须是它自己的字节");
    }

    /// 8 MiB 的测试文本（与 `benchdata/s8m.bin` 同构：`abcdefghij` + 每 120 字节换行）。
    ///
    /// 为什么自己造而不是读 `benchdata/s8m.bin`：测试不得写基准输入，而
    /// `TempPath` 的语义就是「这个测试独占的文件」。同构是为了让行数、行宽这些
    /// 前提与基准一致（见 `gib_buffer_with` 的注释）。
    fn eight_mib_text() -> Vec<u8> {
        // 第一行是标记（测试要读它），余下填充到 8 MiB。
        let mut out = Vec::with_capacity(8 << 20);
        out.extend_from_slice(b"eight-mb");
        let target = 8usize << 20;
        while out.len() < target {
            out.extend_from_slice(b"abcdefghij");
            if out.len() % 120 < 10 {
                out.push(b'\n');
            }
        }
        out.truncate(target);
        out
    }
}
