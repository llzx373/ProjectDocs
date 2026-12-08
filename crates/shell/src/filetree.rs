//! **批次 2.1（PLAN §4 / FR-6.1）**：文件树的**纯逻辑** —— 树结构、排序、一层读取、布局与命中。
//!
//! # 为什么它长成 `tabbar.rs` 的样子
//!
//! 与标签栏同一条纪律：本模块**不认识** `HWND` / `HDC` / `Document` / `Key`。
//! 它读的东西只有一种 —— [`DirReader`] 背后的 `std::fs::read_dir`；它产出的东西
//! 只有两种 —— **节点状态**（哪些目录展开了、每个展开的目录里有哪几项）与
//! **几个矩形**（哪一行画在哪、点到了一个什么）。于是这三件最容易错的事都能在
//! `cargo test` 里钉住，而不需要开一个窗口去点它：
//!
//! | 容易错的事 | 在这里被谁钉住 |
//! |---|---|
//! | 启动时偷偷扫了目录 | [`Tree::new`] 与 `open`：**零次** `read_dir`（`fs_reads()` 计数器断言） |
//! | 展开一层变成了递归 | 一次 [`expand`] 只允许**一次** `read_dir` 调用 |
//! | 排序不稳定 / 大小写两套口径 | [`sort_entries`] + 一串逐条断言的测试 |
//!
//! ```text
//!   app::toggle_sidebar / apply_click / paint
//!         │  给出：根路径、客户区尺寸、缩放、鼠标坐标
//!         ▼
//!   ┌──────────────────────────────────────┐   纯逻辑（本模块）
//!   │ Tree::new / expand / collapse        │ → 节点状态（零 IO，直到 expand）
//!   │ layout(...)                          │ → TreeLayout { rows: [TreeRow], panel }
//!   │ hit_test(...)                        │ → TreeHit { Node(i) | Row(_) | Panel | None }
//!   └──────────────────────────────────────┘
//!                   │
//!                   ▼
//!          std::fs::read_dir（**唯一**的 IO 出口，且只在展开时发生）
//! ```
//!
//! # 铁律 2 的落点：**打开只建结构，不读内容**
//!
//! 本批次唯一真正的风险点是「多了一棵树，但冷启动没有变慢」（PLAN §4）。
//! 若为了画树在启动时扫一遍仓库，就违反 SPEC §4.1 的铁律 2。
//!
//! 所以本模块把「读目录」这一个动作**收窄到一个函数**（[`Tree::expand`]），
//! 并在模块里放了一个**进程级计数器** [`fs_reads`]：每真的调一次 `read_dir`
//! 就加一。于是「启动一个目录项都没读」不是一句承诺，而是一条能红的断言：
//!
//! - `opening_a_tree_reads_no_directory`：建树 + 布局 + 命中 + 折叠/展开一个
//!   **还没展开**的目录，`fs_reads()` 增量必须为 **0**；
//! - `expanding_a_directory_reads_exactly_one_directory`：一次 [`Tree::expand`]
//!   的增量必须是 **1**（不是 0 —— 那说明树没读到东西；也不是 2 —— 那说明递归了）。
//!
//! 计数器是**单调递增的 `AtomicU64`**，不按线程/实例区分：本模块的读只发生在
//! 调用方那一个线程上（主线程的 `run_op`），而「不归零」正是我们要的性质 ——
//! 一条测试造出的读不会让下一条测试的读数变成负数（测试读的是**增量**）。
//!
//! # 与正文、标签栏的位置关系：**垂直通道**，与那条**水平**通道不同
//!
//! `tabbar::TopChannel` 管的是正文区**顶部那一行**（`y = 0`，高 26 px）：关窗对话框 /
//! 备份提示 / 输入条 / 搜索条**共用**它，谁想显示谁就整条占住，标签栏让位。
//! 那条通道的稀缺资源是**宽度**（一行装不下两样东西），所以它的规则是「独占」。
//!
//! 侧边栏的稀缺资源是**高度**，而且它占的是**左边一列**：
//!
//! ```text
//!   y = 0 ┌────────────────────────────────────────────┐
//!         │ 顶部通道（Frame::prompt，28 px，水平独占）   │ ← 只在侧边栏**右侧**
//!         ├──────────┬─────────────────────────────────┤
//!         │ [标签栏]  │                                 │ ← 标签栏也只在右侧
//!         ├──────────┼─────────────────────────────────┤
//!         │ 文件树    │  行号 │ 正文 …                    │
//!         │ (侧边栏)  │                                 │
//!         └──────────┴─────────────────────────────────┘
//! ```
//!
//! 结论：**侧边栏与顶部通道不争同一块像素，所以它不需要进 `TopChannel::ORDER`。**
//! 但它**确实**压缩了标签栏与顶部通道的宽度 —— 它们从 `panel.right` 起画，而不是
//! 从 `x = 0`。这条关系由 [`TreeLayout::right_edge`] 表达，`view::draw_frame` 与
//! `app::paint` 都从它取那个 x，于是「侧边栏开着时标签栏从哪儿开始」只有一个答案。
//!
//! 为什么不做成「侧边栏也让位」：顶部通道那四样都是**临时**的（几秒钟），
//! 而文件树是用户正在用的导航面板。在搜索条出现的那一刻把整棵树藏掉，等于让
//! 用户为了搜一个词丢失他刚展开的那几层。
//!
//! # 懒加载的形状
//!
//! 一棵树只有**展开过的**目录才有孩子。`Tree::new` 只记一个根路径，
//! 第一次 [`Tree::expand`] 根目录时读一次它。此后每展开一个目录读一次那一层。
//! 未展开的目录在屏幕上是一个「有孩子但还没读」的行 —— [`Node::collapsed`]
//! 就是这个状态（`kind == Dir` 且 `expanded == false`）；**不需要**额外的占位节点，
//! 因为「一个目录有没有孩子」在 Windows 上不读目录是**不知道**的（`FILE_ATTRIBUTE_DIRECTORY`
//! 只说它是目录）。于是画面上所有未展开目录都是同一个箭头（`▸`），不做「空目录」的
//! 假承诺 —— 那需要一次 `read_dir` 才知道，而那正是本批次不许做的事。
//!
//! # **切片 E1**：多个顶层根（一个窗口挂多个根）
//!
//! 从 E1 起，`Tree` 有 **N 个根节点**（`roots: Vec<Node>`）而不是一个。设计上只有
//! 三条变化，其余全部沿用单根规则：
//!
//! | 问题 | 单根（旧版逐字节相同） | 多根（E1） |
//! |---|---|---|
//! | 根行 | 第 0 行是整条路径 | 每个根一行，按工作区根列表的顺序排在最前 |
//! | 节点号 | 根 = `0`，子目录 = `nodes` 下标 + 1 | 根 = `0..roots.len()`，子目录 = `roots.len()` + `nodes` 下标 |
//! | 展开/读一层 | [`Tree::open`] 读 1 次 | 每个根各读 1 次（`open` 一次读全部根） |
//! | 监听 | 一个 `TreeWatch` | 每个根一个 `TreeWatch`（在 `app` 里） |
//!
//! 关键不变量：**单根时节点号空间与旧版完全一致**（`0` = 根，`1..` = 子目录），
//! 于是 `rows()` 的行序、`TreeRow::node`、`toggle(1)` 的语义、绘制与命中的全部
//! 既有断言都不用改一行。多根时每个根**各自**持有 `expanded` / `children` /
//! `error` —— 一个根读失败（被删、被改名、没权限）只让它自己那一行变红，其余根
//! 与其它已展开目录不受影响。
//!
//! ## 根被删除 / 改名 / 不可读时的行内提示
//!
//! [`Tree::reload`] 读每个根；读失败时该根行保留，`error` 置位，并在**行文字**后面
//! 追加 `（不可读）`（见 [`Tree::rows`]）。只把名字变红是不够的：用户看不到红色
//! 之外的原因，也分不清「空目录」与「根没了」。子目录读失败仍只染红名字
//! （旧版行为），因为用户只需要知道「这一层打不开」。
//!
//! ## 红法（这些断言在旧单根代码上会红）
//!
//! - `two_roots_are_independent_rows_and_expansions`：两个根各自展开，行序与节点号
//!   互不影响 —— 旧版 `Tree` 只有一个 `root_node`，第二个根根本不存在；
//! - `reloading_one_root_leaves_the_other_root_and_its_error_state_alone`：删掉
//!   第一个根之后只有它的行带 `（不可读）`，第二个根的文件仍在 —— 旧版做不到；
//! - `opening_two_roots_reads_exactly_two_directories`：`open` 每个根读一次，
//!   既不是 1（漏读第二个根）也不是 3（递归）。


use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

// ══════════════════════════════════════════════════════════════════════
// 1. IO：唯一的出口（可替换，因而可测「零读取」）
// ══════════════════════════════════════════════════════════════════════

/// 进程内**真的**调过多少次 `std::fs::read_dir`（只统计本模块的那一次调用）。
///
/// 见模块文档「铁律 2 的落点」。它是 `pub(crate)`：`app.rs` 的启动路径测试
/// 与 `--startuptime` 的诊断都要读它。
pub(crate) static FS_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几个目录。
///
/// 单调递增。测试断言它**前后两次的差**，所以测试之间的先后顺序不影响结论。
///
/// # 为什么它在生产分支里而不是 `#[cfg(test)]`
///
/// 因为 `--startuptime` 的诊断（`app::startup_report`）要把它印出来 ——
/// 那是「启动一个目录项都没读」在**运行期**也能看到的证据，而不是只有
/// `cargo test` 才看得到。多一个 `AtomicU64` 的读，成本是一个 `load`。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn fs_reads() -> u64 {
    FS_READS.load(Ordering::Relaxed)
}

/// 进程内**真的**读过多少个 `.gitignore`（F1-1）。
///
/// # 为什么它与 [`FS_READS`] 是两个计数器
///
/// 「一次展开 = 一次 `read_dir`」那条断言（`expanding_a_directory_reads_exactly_one_directory`）
/// 数的是 `read_dir`；而 F1-1 之后，展开一个**带 `.gitignore` 的**目录还会多读一个
/// **文件**。把两者混在一个数里，那条老断言就只能被改弱（改成「1 或 2」）——
/// 那等于把「不递归、不偷偷扫」的护栏拆了。分开数之后两条都能保持精确：
///
/// - `read_dir` 增量仍然**恰好 1**；
/// - `.gitignore` 增量**恰好 0 或 1**（目录里没有 `.gitignore` 时是 0 ——
///   它的存在性来自同一次 `read_dir` 的结果，**不额外 stat**）。
pub(crate) static CFG_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几个配置文件（`.gitignore`）。口径见 [`CFG_READS`]。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cfg_reads() -> u64 {
    CFG_READS.load(Ordering::Relaxed)
}

/// 「读一层目录」这件事本身。
///
/// # 为什么它是一层间接而不是直接 `std::fs::read_dir`
///
/// 因为「启动零目录读取」这条验收必须是**能红的**：若测试直接数进程做了多少次
/// 系统调用，它既慢又不可移植；若只靠人读代码，一条 `let _ = fs::read_dir(..)`
/// 就能把它绕过去。把出口收成这一个 trait 之后：
///
/// 1. 生产实现 [`RealFs`] 在调 `read_dir` **之前**先给 [`FS_READS`] 加一 ——
///    计数在 IO 的同一行，绕不过去（除非改成不读目录，那正是我们想要的）；
/// 2. 测试实现 [`FakeFs`] 给出可控的目录内容，于是排序、展开、折叠的全部
///    行为都能在单测里断言，不依赖磁盘上真实存在的文件；
/// 3. 计数与内容**同时**可观测 —— 于是「读了 1 次」与「读到了 3 项」可以
///    分开断言（一次读回 0 项 ≠ 一次都没读）。
pub trait DirReader {
    /// 读**这一层**，返回 `(名字, 是不是目录)`。**不递归**（实现里一行递归都没有）。
    ///
    /// 读失败（权限 / 目录刚被删）返回 `Err`：那是一个**可显示**的状态，
    /// 不是 panic 的理由（一个打不开的子目录不该让整棵树消失）。
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>>;

    /// 读一个**目录级配置**（目前只有 `.gitignore`）。`None` = 不存在或读不了。
    ///
    /// # 为什么它是 `DirReader` 的第二个方法，而不是在 `filetree` 里直接 `fs::read`
    ///
    /// 与 [`DirReader::read_dir`] 同一条纪律：**IO 的出口必须可替换、可计数**。
    /// 于是「过滤规则进约定之后，展开一层仍然只读一个目录」这件事能在 `cargo test`
    /// 里断言（测试替身给出可控的 `.gitignore` 内容，并把读次数记在
    /// [`CFG_READS`] 上）。
    ///
    /// 缺省实现读真实文件并计数 —— 生产实现 [`RealFs`] 走的就是它。
    fn read_config(&self, path: &Path) -> Option<Vec<u8>> {
        CFG_READS.fetch_add(1, Ordering::Relaxed);
        std::fs::read(path).ok()
    }
}

/// 生产实现：真的 `read_dir`。
///
/// 无状态、`Copy` —— 建它是零成本的，不需要在 `Tree` 里存一个 `Box<dyn _>`。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealFs;

impl DirReader for RealFs {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
        // **计数与 IO 在同一行**：这一行是「启动零目录读取」那条断言的唯一开关。
        // 如果有人把本函数改成在别处读目录（或从这个函数之外调用 `fs::read_dir`），
        // `expanding_a_directory_reads_exactly_one_directory` 会红。
        FS_READS.fetch_add(1, Ordering::Relaxed);
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            // 单个条目出错（权限/竞态删除）跳过它而不是让整层失败：
            // 一个坏条目不该把用户刚展开的目录变回一个空的。
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                // 非 UTF-8 文件名（Windows 上可能是任意 UTF-16）：本项目的全部
                // 界面文字都是 UTF-8 `String`，把它塞进树里会让标题栏与命中测试
                // 各有一套编码。跳过并如实留白，比显示一个替换字符更像「它不在」。
                continue;
            };
            // `file_type()` 在 Windows 上来自 `read_dir` 已经拿到的
            // `WIN32_FIND_DATA.dwFileAttributes`，**不额外**做一次 stat。
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push((name, is_dir));
        }
        Ok(out)
    }
}

// ══════════════════════════════════════════════════════════════════════
// 2. 数据模型：节点与树
// ══════════════════════════════════════════════════════════════════════

/// 树里的一个目录（只有**展开过的**目录才会在树里有一个节点）。
///
/// # 为什么文件不是节点
///
/// 10 万个文件的仓库里有 10 万个文件、几百个目录。文件只需要「在某一层里有一个
/// 名字」—— 它们存在父目录的 [`Node::children`] 里，不进节点表。这样：
///
/// - 展开一个 2 万文件的目录 = 一次 `read_dir` + 一次排序 + 一个 `Vec`，
///   **零**个新节点；
/// - 「节点表」的长度上界是「展开过的目录数」，与仓库大小无关；
/// - 折叠一个大目录 = 摘掉一条 `Vec`，不涉及任何树的重新平衡。
///
/// 代价是「一个文件在树里没有身份」（不能选中它做别的事）—— 本批次不需要：
/// 点文件的动作是「把它开成标签」（`app::open_into_window`），路径由父目录 + 名字拼。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// 这一层的完整路径（由父节点的 `path` + 名字拼出来，**不**做 `canonicalize`）。
    ///
    /// 不做规范化的理由：`canonicalize` 是一次**磁盘 IO**（每个节点一次），
    /// 而它换来的「`\\?\` 前缀与短名统一」在本项目的使用方式（打开文件、再读一层）
    /// 里没有收益 —— `std::fs` 对两种形态都能工作。
    pub path: PathBuf,
    /// 显示名（最后一节；根节点是它自己的路径显示）。
    pub name: String,
    /// 在父节点里的缩进层级（根 = 0）。
    pub depth: u32,
    /// 是否展开了（`false` = 这一层还没读，或者读完之后被折叠了）。
    pub expanded: bool,
    /// 展开之后读到的孩子（按 [`sort_entries`] 排好；折叠时**保留**）。
    ///
    /// # 为什么折叠不丢孩子
    ///
    /// 折叠再展开是用户最高频的操作之一（在两棵子树之间来回看）。保留它意味着
    /// 第二次展开**零次 IO**，也意味着「再展开一次会重新读」这条反直觉的行为
    /// 不会出现。代价是折叠掉的大目录仍占内存 —— 而那正是用户刚才要求看的东西，
    /// 他随时可能再展开一次。
    pub children: Vec<Entry>,
    /// 读这一层时的错误（`None` = 读成功或还没读）。画成一个红色的 `（打不开）` 行。
    pub error: Option<String>,
    /// **F1-1**：这个目录**相对它所属根**的路径（`/` 分隔；根自己 = 空串）。
    ///
    /// `.gitignore` 的作用域判据要的是「相对根」而不是绝对路径（规则写在
    /// `.gitignore` 所在目录上，`gitignore::Gitignore::layer` 的 `dir` 参数就是它）。
    pub rel: String,
    /// **F1-1**：这一层**生效中**的 `.gitignore` 规则（父级继承 + 本目录那一份）。
    ///
    /// 用 `Arc` 是为了让「子目录继承父目录的规则」是一次引用计数加法而不是
    /// 一次规则表复制：一棵展开 200 层的树也只有 200 个 `Arc`，规则本身只在
    /// 真正出现 `.gitignore` 的那几层才新增。
    ///
    /// **它只在读这一层时更新**：没读过（或读失败）的目录保持父级那一份，
    /// 于是「折叠着的目录」不会因为一次刷新而凭空多出规则。
    pub rules: std::sync::Arc<crate::gitignore::Gitignore>,
}

impl Node {
    /// 这一行画不画「展开箭头」（目录恒画，只是方向不同）。
    ///
    /// 恒 `true` 是**故意的**：`Node` 只表示目录（文件不进节点表，见
    /// [`Node::children`] 的文档）。留着这个方法是让「节点 ⇔ 目录」这条
    /// 对应关系写在代码里，而不是靠读者从 `Node` 这个名字推。
    #[allow(dead_code)]
    pub fn is_dir(&self) -> bool {
        true
    }

    /// 屏幕上这一行的文字。
    ///
    /// 根节点的名字是路径本身（`F:\srcs\ProjectDocs`）—— 用户需要知道这棵树
    /// 的根在哪，而根的名字（`ProjectDocs`）在窗口标题里已经有了。
    #[allow(dead_code)]
    pub fn label(&self) -> &str {
        &self.name
    }
}

/// 目录里的一项（文件或子目录）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 名字（不含路径）。
    pub name: String,
    /// 是目录吗（决定箭头与点击行为）。
    pub is_dir: bool,
    /// 完整路径（父目录路径 + 名字）。
    ///
    /// 不做 `canonicalize`：那是一次**磁盘 IO**，而「展开一个 2 万文件的目录」
    /// 不许有 2 万次额外 IO（与 `sort_entries` 的文档同一条理由）。
    pub path: PathBuf,
    /// 若这一项是**已经登记过节点**的子目录，这里是它的节点号（1 起；0 是根）。
    ///
    /// # 为什么要在这里存节点号
    ///
    /// [`Tree::rows`] 每帧都要线性化，而「这个孩子对应哪个节点」的答案原本要靠
    /// 路径反查（`O(nodes)` 一次）。把它存进 `Entry` 之后，登记节点时顺手回写
    /// 一次（`O(父层的孩子数)`，只在点击那一刻发生），绘制与命中路径上就只剩
    /// 一次数组下标访问。
    pub node: Option<usize>,
}

impl Entry {
    /// 一个还没登记节点的项（读目录时就是这样）。
    fn plain(name: String, is_dir: bool, path: PathBuf) -> Self {
        Self {
            name,
            is_dir,
            path,
            node: None,
        }
    }
}

/// **F2-3**：文件树里已读层的排序方向（`tree.sort`）。
///
/// # 为什么只有「按名字」的两个方向
///
/// 按修改时间 / 大小排序要 `mtime` / `len`，而 `DirReader::read_dir` 的契约里
/// 只有 `(名字, 是否目录)` —— 加两个字段意味着**每一次读目录都要取属性**，
/// 那是本项唯一可能碰到 IO 的地方。所以这里只提供**真的会生效**的两种顺序
/// （与 `preview.width` 只提供引擎真的接受的范围同一条纪律）：设置页不摆
/// 「点了没反应」的选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// 按名字升序（A → Z，目录在前时目录先出现）。
    #[default]
    NameAsc,
    /// 按名字降序。
    NameDesc,
}

static SORT_ORDER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// **F2-3**：目录是否排在文件前面（`tree.sort_dirs_first`，缺省 `true`）。
static DIRS_FIRST: AtomicBool = AtomicBool::new(true);

/// 当前的排序方向。
pub fn sort_order() -> SortOrder {
    match SORT_ORDER.load(Ordering::Relaxed) {
        1 => SortOrder::NameDesc,
        _ => SortOrder::NameAsc,
    }
}

/// 设置排序方向（下一次读目录 / 重建树时生效）。
pub fn set_sort_order(order: SortOrder) {
    SORT_ORDER.store(
        match order {
            SortOrder::NameAsc => 0,
            SortOrder::NameDesc => 1,
        },
        Ordering::Relaxed,
    );
}

/// 目录是否排在文件前面。
pub fn sort_dirs_first() -> bool {
    DIRS_FIRST.load(Ordering::Relaxed)
}

/// 设置「目录优先」。
pub fn set_sort_dirs_first(on: bool) {
    DIRS_FIRST.store(on, Ordering::Relaxed);
}

/// 排序：目录在前（可关），然后按名字（不区分大小写，方向可配），最后按原名兜底。
///
/// # 三条规则各自的理由
///
/// 1. **目录在前**：这是资源管理器 / VS Code / 所有代码编辑器的共同约定。
///    混排会让用户在「`Cargo.toml` 与 `crates` 之间」花时间分辨哪个能展开。
/// 2. **不区分大小写**：Windows 的文件系统语义就是不区分（`README.md` 与
///    `readme.md` 不共存），而按字节序排会把所有大写开头的文件排到前面
///    （`Cargo.toml` 在 `crates` 之前、`README` 在 `benches` 之前），看起来像
///    「随机顺序」。VS Code 在 Windows 上就是这个口径。
/// 3. **同名时按原名逐字节**（`a` vs `A`）：不区分大小写的比较对这两者相等，
///    若不再补一条，`sort_unstable` 的相等元素顺序是**不确定的** ——
///    同一个目录两次展开可能给出不同的顺序，而 `sort_entries` 的结果会被缓存
///    进 [`Node::children`]，用户折叠再展开就会看到「东西换了位置」。
///
/// 用 `sort_unstable_by`（不是 `sort_by`）：`Entry` 是 3 个字段的纯值类型、
/// 没有需要保持相对顺序的相等语义（规则 3 已经让「相等」只剩完全相同的情况），
/// 而 `sort_unstable` 不做额外的 `Vec` 分配 —— 对一个 2 万项的目录这是 160 KB。
pub fn sort_entries(entries: &mut [Entry]) {
    sort_entries_with(entries, sort_order(), sort_dirs_first());
}

/// **F2-3**：[`sort_entries`] 的纯内核（顺序与「目录优先」都当参数传）。
///
/// 抽出来是为了让「换排序」这件事能在单测里钉死，而不必改进程级的开关
/// （并行跑的另一个测试会踩到它）。生产路径**只**通过 [`sort_entries`] 调它。
pub fn sort_entries_with(entries: &mut [Entry], order: SortOrder, dirs_first: bool) {
    entries.sort_unstable_by(|a, b| {
        // ① 目录优先（关掉时这一项不参与比较）。
        let by_kind = if dirs_first {
            b.is_dir.cmp(&a.is_dir)
        } else {
            std::cmp::Ordering::Equal
        };
        let by_name = || {
            let folded = a.name.to_lowercase().cmp(&b.name.to_lowercase());
            match order {
                SortOrder::NameAsc => folded,
                SortOrder::NameDesc => folded.reverse(),
            }
        };
        by_kind
            .then_with(by_name)
            // ③ 原名逐字节（确定性；见上）。
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// 文件树本身。
///
/// # 它持有的一切都是「已经读过的」
///
/// 除了 `root` 那一个路径字符串，本结构里的每个字段都是 [`Tree::expand`] 之后
/// 才有的东西。`Tree::new` 一次 IO 都不做 —— 这是本批次的核心许诺，
/// 由 `opening_a_tree_reads_no_directory` 钉住。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    /// **切片 E1**：全部顶层根节点（至少一个；`roots[0]` 是主根）。
    ///
    /// 单根时它就是旧版的 `root_node` —— 节点号 `0`、行序第 0 行、`open` 读一次，
    /// 全部与旧版逐字节相同。多根时每个根各持有自己的 `expanded` / `children` /
    /// `error`，互不牵连。
    roots: Vec<Node>,
    /// 已经展开的目录节点，按**打开顺序**（下标是 [`TreeLayout`] 里的节点号的来源）。
    ///
    /// 顺序 = 父节点在 `children` 里的位置 + 展开的先后，由 [`Tree::rows`] 算出
    /// 屏幕行序。这里刻意不维护一棵「真正的树」：屏幕上的行序是一个**线性化**的
    /// 结果，而线性化只需要 DFS 一次 —— 在 [`Tree::rows`] 里做，做到一半就停
    /// （用户看不完 2 万行）。维护父子指针只会让折叠变成一次多处引用计数。
    ///
    /// **节点号**：根占 `0..roots.len()`，子目录是 `roots.len() + nodes 下标`
    /// （单根时回到旧版的 `0` / `1..`）。
    nodes: Vec<Node>,
    /// 缓存：上一次 [`Tree::rows`] 的输出是否还等于当前状态。
    ///
    /// 生产路径**不**用它（`layout` 每帧重算 —— 见 `layout` 文档的「为什么不缓存」）；
    /// 它是 [`Tree::row_count`] 的实现细节，那也是给状态栏/诊断用的。
    expanded_count: usize,
    /// **F1-1**：这棵树**建的时候**是否遵守 `.gitignore`。
    ///
    /// # 为什么是每棵树的一份快照，而不是每次读都去问全局开关
    ///
    /// 全局开关（`traverse::respect_gitignore`）是**活的**：用户在设置页一改，
    /// 下一次读就该按新值。但「每次 `read_layer` 都读一次全局 `AtomicBool`」会让
    /// 单元测试互相干扰（并行跑的另一个测试可以把它翻掉），也会让「同一棵树里
    /// 一半目录按新规则、一半按旧规则」成为可能。
    ///
    /// 所以取快照：建树时读一次全局值，设置页改完由 `app` **丢掉重建**整棵树
    /// （与 `sidebar.show_hidden` 同一条路）。于是树的行为在整个生命周期里自洽，
    /// 测试也能逐个 Tree 给出确定的值。
    respect: bool,
}

impl Tree {
    /// 建一棵**没有读过任何东西**的树。**零次 `read_dir`。**
    ///
    /// 根节点此刻是 `expanded == false`、`children` 空 —— 屏幕上它是一个
    /// 带 `▸` 的一行，看起来与别的未展开目录一样。区别在于它下面没有缩进的行，
    /// 而那正是懒加载在视觉上的全部表现。
    ///
    /// **切片 E1** 之后生产路径改走 [`Tree::with_roots`]（工作区可能多根）；
    /// 单根便利入口留着给测试与诊断。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(root: PathBuf) -> Self {
        let name = root.display().to_string();
        Self::with_roots(vec![(root, name)])
    }

    /// **切片 E1**：建一棵有多个顶层根的树（`(路径, 显示名)`，顺序 = 行序）。
    ///
    /// 显示名由调用方给（工作区模型里的 `Root::name`）：单根时是整条路径，
    /// 多根时是目录名。空列表退回一个空路径根（防御；生产路径不会传空 ——
    /// `Workspace` 至少有一个根）。
    pub fn with_roots(roots: Vec<(PathBuf, String)>) -> Self {
        let mut nodes = Vec::with_capacity(roots.len());
        for (path, name) in roots {
            nodes.push(Node {
                path,
                name,
                depth: 0,
                expanded: false,
                children: Vec::new(),
                error: None,
                rel: String::new(),
                rules: std::sync::Arc::new(crate::gitignore::Gitignore::new()),
            });
        }
        if nodes.is_empty() {
            nodes.push(Node {
                path: PathBuf::new(),
                name: String::new(),
                depth: 0,
                expanded: false,
                children: Vec::new(),
                error: None,
                rel: String::new(),
                rules: std::sync::Arc::new(crate::gitignore::Gitignore::new()),
            });
        }
        Self {
            roots: nodes,
            nodes: Vec::new(),
            expanded_count: 0,
            respect: crate::traverse::respect_gitignore(),
        }
    }

    /// **F1-1**：这棵树遵守 `.gitignore` 吗（建树时的快照）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn respect_gitignore(&self) -> bool {
        self.respect
    }

    /// **F1-5**：把树展开到 `path` 的祖先，并返回它在行列表里的位置。
    ///
    /// # 它读几个目录
    ///
    /// **只读祖先链上还没展开的那几层**，每层一次 `read_dir`（与用户手点同一条
    /// 懒加载规则）；已经展开过的层零次读。深度超过 [`REVEAL_MAX_DEPTH`] 时**停**，
    /// 并在 `error` 里说明 —— 一个 80 层的 `node_modules` 不该让「定位」变成一次深扫。
    ///
    /// # 找不到的两种情形，说法不同
    ///
    /// - 路径不在任何根下：`不在工作区里`（用户可能在看另一个窗口的文件）；
    /// - 某一层的目录项里没有下一个组件：**在那一层停**，说明缺哪一段。
    ///   这也覆盖了「文件被 `.gitignore` 排除」—— 树里根本没有它，而不是「展开了却看不见」。
    ///
    /// 目标本身**不展开**（它是文件时没有可展开的；是目录时用户要的是「看到它」）。
    pub fn reveal(&mut self, path: &Path, fs: &impl DirReader) -> Reveal {
        let Some(root_index) = self
            .roots
            .iter()
            .enumerate()
            .filter(|(_, root)| path.starts_with(&root.path))
            .max_by_key(|(_, root)| root.path.as_os_str().len())
            .map(|(index, _)| index)
        else {
            return Reveal {
                row: None,
                reads: 0,
                error: Some("不在工作区里".to_string()),
            };
        };
        let root_path = self.roots[root_index].path.clone();
        let Ok(rel) = path.strip_prefix(&root_path) else {
            return Reveal {
                row: None,
                reads: 0,
                error: Some("不在工作区里".to_string()),
            };
        };
        let components: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if components.is_empty() {
            // 目标就是根自己。
            return Reveal {
                row: Some(root_index),
                reads: 0,
                error: None,
            };
        }
        if components.len() > REVEAL_MAX_DEPTH {
            return Reveal {
                row: None,
                reads: 0,
                error: Some(format!("路径超过 {REVEAL_MAX_DEPTH} 层，定位已停止")),
            };
        }
        let mut reads = 0usize;
        // 根那一层：没展开就展开（一次 `read_dir`）。
        if !self.roots[root_index].expanded {
            self.toggle_root_at(root_index, fs);
            reads += 1;
        }
        let mut node = root_index;
        let mut current = root_path;
        for (depth, name) in components.iter().enumerate() {
            let is_target = depth + 1 == components.len();
            let child_path = current.join(name);
            let found = self
                .node_at(node)
                .is_some_and(|parent| parent.children.iter().any(|entry| entry.name == *name));
            if !found {
                let where_ = if depth == 0 {
                    "根目录里".to_string()
                } else {
                    format!("「{}」里", current.display())
                };
                return Reveal {
                    row: None,
                    reads,
                    error: Some(format!("{where_}没有「{name}」")),
                };
            }
            if is_target {
                break;
            }
            // 中间层：登记成节点，需要时展开。
            let id = self.intern(child_path.clone(), name.clone(), depth as u32 + 1);
            if !self.is_expanded(id) {
                self.toggle(id, fs);
                reads += 1;
            }
            node = id;
            current = child_path;
        }
        let row = self.rows(usize::MAX).iter().position(|r| r.path == path);
        Reveal {
            row,
            reads,
            error: None,
        }
    }

    /// **F1-1**：显式指定这棵树是否遵守 `.gitignore`。
    ///
    /// 生产路径不用它（建树时自动取全局值）；测试用它把行为**钉死**，免得
    /// 并行跑的另一个测试改了全局开关让这条变红。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_respect_gitignore(&mut self, on: bool) {
        self.respect = on;
    }

    /// 根的个数（≥ 1）。
    ///
    /// 生产路径用它区分「单根 ⇒ 旧版行为」与「多根 ⇒ 按根分组」；也是
    /// `app::tree_click` 判断一个节点号是不是根的唯一依据。
    pub fn root_count(&self) -> usize {
        self.roots.len()
    }

    /// 主根路径（旧版的「那个根」）。
    ///
    /// 与 [`Tree::root_node`] 一起构成「树根在哪」的两个视角（路径 / 节点）：
    /// 生产路径用后者（绘制要名字、要展开状态），前者给诊断与测试。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn root(&self) -> &Path {
        &self.roots[0].path
    }

    /// 第 `index` 个根节点的路径。
    pub fn root_path(&self, index: usize) -> Option<&Path> {
        self.roots.get(index).map(|node| node.path.as_path())
    }

    /// 主根节点（屏幕上第一行的那个）。
    ///
    /// 生产路径读的是 [`Tree::rows`]（它把根也线性化成前面的行）；这个访问器是
    /// 诊断与测试的入口（「根读成功了吗」「根的孩子有几个」）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn root_node(&self) -> &Node {
        &self.roots[0]
    }

    /// 主根展开了吗。
    ///
    /// 生产路径不调它（`rows` 自己看根节点的 `expanded`）；它给诊断用 ——
    /// `--startuptime` 要回答「树到底读了没有」，而这个布尔就是那个问题的答案。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_open(&self) -> bool {
        self.roots[0].expanded
    }

    /// 展开过的目录数（**不是**仓库里的目录数 —— 那要读才知道）。
    ///
    /// 它是「这棵树到底花了多少内存」的直接量：只有展开过的目录在 `nodes` 里。
    ///
    /// 诊断入口（`PDC_DEBUG_TREE=1` 那一行），也是测试断言「点两下不会长出两个
    /// 节点」的入口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn expanded_count(&self) -> usize {
        self.expanded_count
    }

    /// 把**每一个**根目录各展开一层（每棵树的**唯一**一次「用户还没点任何东西
    /// 就读取」的入口）。
    ///
    /// # 读量
    ///
    /// 每个还没展开的根读一次 `read_dir`。单根 = 旧版的**1 次**；多根 = N 次
    /// （每个根独立，互不递归）。已经展开的根不重读 —— 这与旧版「`open` 总是读一次
    /// 根」的差别只出现在「同一个 Tree 上第二次 open」，而生产路径不会那样调用
    /// （`open` 只在新树建好之后调一次）。为了单根时仍与旧版**逐字节等价**，
    /// 单根的 `open` 仍然无条件读一次。
    ///
    /// 调用方**只在用户真的要看树时**调它（`Ctrl+B` 打开侧边栏之后那次重绘之前），
    /// 绝不在启动路径上调 —— 见 `app::toggle_sidebar` 的文档。
    pub fn open(&mut self, fs: &impl DirReader) {
        let single = self.roots.len() == 1;
        for index in 0..self.roots.len() {
            if !single && self.roots[index].expanded {
                continue;
            }
            self.read_root(index, fs, true);
        }
        self.recount();
    }

    /// 把一个根本身读一层，写进它的 `children` / `error`。
    ///
    /// `mark_open` 决定读完之后是否把根标成展开：`open` / 第一次展开 / 新增根要
    /// （用户请求的就是「看见这一层」），`reload` 不要（刷新不能把折叠的根拉开）。
    fn read_root(&mut self, index: usize, fs: &impl DirReader, mark_open: bool) {
        let path = self.roots[index].path.clone();
        // 根的 `rel` 恒为空串（规则文件的作用域就是根自己），父级规则也是空的 ——
        // 根自己的 `.gitignore` 由 `read_layer` 在这一层叠上去。
        let read = read_layer(
            fs,
            &path,
            "",
            &std::sync::Arc::new(crate::gitignore::Gitignore::new()),
            self.respect,
        );
        if mark_open {
            self.roots[index].expanded = true;
        }
        self.roots[index].rel = String::new();
        self.roots[index].rules = read.rules;
        match read.entries {
            Ok(entries) => {
                self.roots[index].children = entries;
                self.roots[index].error = None;
            }
            Err(error) => {
                self.roots[index].children.clear();
                self.roots[index].error = Some(error);
            }
        }
    }

    /// **切片 E1**：加一个顶层根（追加到行序末尾），读它一层。
    ///
    /// 返回新根的节点号（= 下标）。零次 IO 的版本见 [`Tree::add_root_unopened`]：
    /// 会话恢复用它 —— 启动路径不该为一个「用户没点过」的根读目录。
    pub fn add_root(&mut self, path: PathBuf, name: String, fs: &impl DirReader) -> usize {
        self.push_root(path, name);
        let index = self.roots.len() - 1;
        self.read_root(index, fs, true);
        self.recount();
        index
    }

    /// 加一个**还没展开**的顶层根（零次 IO）。
    ///
    /// 会话恢复把上次的根列表装回来时用它：根行立刻可见，展开那一层要等用户点
    /// （与树里其它未展开目录同一条规则），于是恢复多根会话不新增任何目录读取。
    pub fn add_root_unopened(&mut self, path: PathBuf, name: String) -> usize {
        self.push_root(path, name);
        self.roots.len() - 1
    }

    fn push_root(&mut self, path: PathBuf, name: String) {
        self.roots.push(Node {
            path,
            name,
            depth: 0,
            expanded: false,
            children: Vec::new(),
            error: None,
            rel: String::new(),
            rules: std::sync::Arc::new(crate::gitignore::Gitignore::new()),
        });
    }

    /// 重读**所有**根与已展开的目录（C14 的全量刷新）。
    pub fn reload(&mut self, fs: &impl DirReader) {
        for index in 0..self.roots.len() {
            self.read_root(index, fs, false);
        }
        self.reload_nodes(fs);
        self.relink();
        self.recount();
    }

    /// **切片 E1**：只重读**一个**根（以及它下面已展开的目录）。
    ///
    /// # 为什么需要它
    ///
    /// 每个根有一个独立的 `TreeWatch`。某个根里新建了一个文件时，重读**另一个**
    /// 根是白费的 IO，也会让另一个根上的「打不开」状态被无关事件清掉。
    /// 返回值是「这个根存在吗」—— `false` 表示根行现在带着错误（被删/改名/没权限），
    /// 调用方据此给状态栏一句人话。
    pub fn reload_root(&mut self, index: usize, fs: &impl DirReader) -> bool {
        if index >= self.roots.len() {
            return false;
        }
        let path = self.roots[index].path.clone();
        let old_expanded = self.roots[index].expanded;
        self.read_root(index, fs, false);
        self.roots[index].expanded = old_expanded;
        // 只重读**这个根下面**的已展开目录：另一个根的树状态不受影响
        // （「每根独立监听」的落点 —— 一次根事件不该重读整片森林）。
        self.reload_nodes_under(Some(&path), fs);
        self.relink();
        self.recount();
        self.roots[index].error.is_none()
    }

    fn reload_nodes(&mut self, fs: &impl DirReader) {
        self.reload_nodes_under(None, fs);
    }

    /// 重读已展开的目录节点；`only_under` 给出时只重读落在那个根之下的节点。
    fn reload_nodes_under(&mut self, only_under: Option<&Path>, fs: &impl DirReader) {
        for index in 0..self.nodes.len() {
            if !self.nodes[index].expanded {
                continue;
            }
            if only_under.is_some_and(|root| !self.nodes[index].path.starts_with(root)) {
                continue;
            }
            let path = self.nodes[index].path.clone();
            let rel = self.nodes[index].rel.clone();
            let parent_rules = self.nodes[index].rules.clone();
            let respect = self.respect;
            let read = read_layer(fs, &path, &rel, &parent_rules, respect);
            self.nodes[index].rules = read.rules;
            match read.entries {
                Ok(entries) => {
                    self.nodes[index].children = entries;
                    self.nodes[index].error = None;
                }
                Err(error) => {
                    self.nodes[index].children.clear();
                    self.nodes[index].error = Some(error);
                }
            }
        }
    }

    /// 折叠**全部**根（不丢孩子）—— 侧边栏那个「全部收起」的形状。
    ///
    /// `toggle_root` 与「全部收起」使用：只改 `expanded`，孩子留着，零次 IO。
    /// 单根时与旧版 `close` 逐字节相同。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn close(&mut self) {
        for root in self.roots.iter_mut() {
            root.expanded = false;
        }
        self.recount();
    }

    /// 切换**主根**的展开状态（旧入口）。
    ///
    /// **切片 E1** 之后 `app::tree_click` 统一走 [`Tree::toggle_root_at`]（根号
    /// 可能是 0..N 中任意一个）；这个方法留给测试与诊断。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn toggle_root(&mut self, fs: &impl DirReader) {
        self.toggle_root_at(0, fs);
    }

    /// **切片 E1**：切换第 `index` 个根的展开状态。返回 `false` = 下标越界。
    ///
    /// 折叠方向与「已读过的再展开」零次 IO；只有第一次展开才读一层。
    pub fn toggle_root_at(&mut self, index: usize, fs: &impl DirReader) -> bool {
        if index >= self.roots.len() {
            return false;
        }
        if self.roots[index].expanded {
            self.roots[index].expanded = false;
            self.recount();
            return true;
        }
        if self.roots[index].children.is_empty() && self.roots[index].error.is_none() {
            self.read_root(index, fs, true);
        } else {
            self.roots[index].expanded = true;
        }
        self.recount();
        true
    }

    /// 在节点号 `node` 上切换展开/折叠。返回 `true` 表示屏幕行数可能变了。
    ///
    /// # 一层的读只发生在这里
    ///
    /// 折叠方向**零次 IO**（孩子留着）；展开方向，若 `children` 已经有内容，
    /// 也**零次 IO**（这是「折叠再展开」那条路径）。只有「第一次展开」才读一次
    /// —— 于是 [`fs_reads`] 的增量在展开/折叠两次之间是 **1**，而不是 2、也不是 0。
    ///
    /// # 为什么不再做「点两下别读两次」的并发去重
    ///
    /// 读取是同步的、发生在主线程的 `run_op` 里（与「所有输入都走邮箱」同一条
    /// 纪律），所以「同一个目录同时被展开两次」在结构上不可能出现。
    ///
    /// # 节点号是 `nodes` 下标 + 1（0 留给根）
    ///
    /// 与 [`Tree::path_of`] / [`Tree::is_expanded`] 同一个约定；`node == 0` 时
    /// 本函数返回 `false`（根由 [`Tree::open`] / [`Tree::close`] 负责）。
    pub fn toggle(&mut self, node: usize, fs: &impl DirReader) -> bool {
        // 根号（`0..roots.len()`）由 `toggle_root_at` 负责；这里只处理子目录。
        // 单根时 `roots.len() == 1`，于是与旧版的 `node - 1` 逐字节相同。
        let Some(idx) = node.checked_sub(self.roots.len()) else {
            return false;
        };
        let Some(n) = self.nodes.get(idx) else {
            return false;
        };
        if n.expanded {
            self.nodes[idx].expanded = false;
            self.recount();
            return true;
        }
        // 已经有孩子（折叠过）：直接展开，零次 IO。
        if !n.children.is_empty() || n.error.is_some() {
            self.nodes[idx].expanded = true;
            self.recount();
            return true;
        }
        let path = n.path.clone();
        // **F1-1**：父级规则在 `intern` 时就按最长前缀存好了（见 `Tree::inherit_for`）。
        let rel = n.rel.clone();
        let parent_rules = n.rules.clone();
        let respect = self.respect;
        let read = read_layer(fs, &path, &rel, &parent_rules, respect);
        // 走到这里时 `n` 的借用已经结束（`path` / `rel` / `rules` 都是 clone 出来的）——
        // 所以能直接改 `self.nodes[idx]`。
        self.nodes[idx].rules = read.rules;
        match read.entries {
            Ok(entries) => {
                self.nodes[idx].children = entries;
                self.nodes[idx].error = None;
            }
            Err(e) => {
                self.nodes[idx].children.clear();
                self.nodes[idx].error = Some(e);
            }
        }
        self.nodes[idx].expanded = true;
        // 新读出来的项全是 `node: None` —— 把「已经登记过的子目录」的号补回去。
        // 正常路径上这里是空转（这一层是第一次读，孩子都没登记过），但
        // [`Tree::reload`] 之后的重读会用到它。
        self.relink();
        self.recount();
        true
    }

    /// 重新数一遍展开过的目录（只在该层面变动时调用，不在每帧）。
    fn recount(&mut self) {
        self.expanded_count = self.roots.iter().filter(|n| n.expanded).count()
            + self.nodes.iter().filter(|n| n.expanded).count();
    }

    /// 屏幕上的行数（**全部**行，含屏幕外的）。
    ///
    /// 只给诊断与状态栏用；绘制不用它（绘制按需遍历、到填满一屏就停）。
    pub fn row_count(&self) -> usize {
        self.rows(usize::MAX).len()
    }

    /// 线性化成一屏的行（DFS，**到 `max` 行为止**）。
    ///
    /// # `max` 参数是这个方法的全部意义
    ///
    /// 一个展开了 2 万文件的目录如果被整段线性化，每帧就要分配 2 万个
    /// [`TreeRow`] —— 那是每帧几百微秒到几毫秒，而屏幕上只画得下 30 行。
    /// `max` 让「画一屏」的成本只与**屏幕高度**有关，与仓库大小无关。
    /// 这与 `scroll` 的「一次只排一屏」是同一条纪律。
    ///
    /// 根节点永远是最前面的行（不管它展不展开）—— 否则侧边栏在打开的那一刻是空白的，
    /// 而用户看不到「根在哪」。单根时第 0 行就是根（与旧版逐字节相同）；多根时
    /// 每个根占一行，然后是该根自己的 DFS 子树。
    ///
    /// # 根被删 / 改名 / 不可读时的行内提示
    ///
    /// 根行有 `error` 时，显示名后面追加 `（不可读）`。只把名字染红不够：
    /// 用户分不清「空目录」与「根没了」，也看不到原因。子目录读失败仍只染红名字
    /// （旧版行为）—— 用户点它时展开状态会立刻变成「读过但打不开」。
    ///
    /// # 为什么返回**拥有**的名字而不是 `&str`
    ///
    /// 第一版返回 `TreeRow<'a>`（借 `Tree` 里的 `String`），于是「这一行是哪个
    /// 节点」只能靠路径反查 —— 每次查询是一次 `O(nodes)` 的线性扫描，一屏 30 行
    /// 是 30 × 300 次比较。改成让 [`Entry`] 自带节点号之后，线性化退化为一次
    /// DFS，而代价是每行一个 `String` 的 clone：**只对屏幕上放得下的那些行**
    /// 发生（`max` 就是这么用的），30 个短字符串 ≈ 1 µs 量级。
    ///
    /// 两版都测过「一个 2 万行的树只给 37 个矩形」，见
    /// `layout_only_gives_rects_to_the_rows_that_fit`。
    pub fn rows(&self, max: usize) -> Vec<TreeRow> {
        let mut out = Vec::new();
        if max == 0 {
            return out;
        }
        for (index, root) in self.roots.iter().enumerate() {
            if out.len() >= max {
                break;
            }
            out.push(TreeRow {
                name: root_row_name(root),
                depth: 0,
                is_dir: true,
                expanded: root.expanded,
                // 根节点的节点号 = 它在 `roots` 里的下标（单根时就是 0）。
                node: Some(index),
                path: root.path.clone(),
                // 读失败时根自己那一行要标成错误（否则用户看不到「为什么它是空的」）。
                error: root.error.clone(),
            });
            if !root.expanded {
                continue;
            }
            // DFS：`stack` 里放「还没走完的孩子切片 + 下一个走哪个 + 那一层的深度」。
            //
            // 用显式栈而不是递归：一棵展开 500 层的深目录树在递归里会爆栈，
            // 而爆栈的进程退出没有任何可显示的提示。显式栈的代价是几行代码。
            let mut stack: Vec<(&[Entry], usize, u32)> = vec![(root.children.as_slice(), 0, 0)];
            'dfs: while let Some((slice, next, depth)) = stack.pop() {
                let Some(entry) = slice.get(next) else {
                    continue;
                };
                // 再问一次「是不是该停了」：`max` 是**硬**上限（一屏 37 行就是 37 行），
                // 而下面那次压栈会让「上一轮已经填满」的情况多走一圈。
                if out.len() >= max {
                    break 'dfs;
                }
                // 先把自己放回去（下一个孩子），再压孩子 —— 这样顺序仍是 DFS 前序。
                stack.push((slice, next + 1, depth));
                let child = entry.node.and_then(|n| self.node_at(n));
                out.push(TreeRow {
                    name: entry.name.clone(),
                    depth: depth + 1,
                    is_dir: entry.is_dir,
                    expanded: child.is_some_and(|c| c.expanded),
                    node: entry.node,
                    path: entry.path.clone(),
                    // 子目录自己读失败时，它那一行带上原因（画成错误色）。
                    error: child.and_then(|c| c.error.clone()),
                });
                if out.len() >= max {
                    break;
                }
                // 若这个子目录**展开着**，把它的孩子压进栈（这才是「可见的行」的定义）。
                if let Some(c) = child {
                    if c.expanded && !c.children.is_empty() {
                        stack.push((c.children.as_slice(), 0, depth + 1));
                    }
                }
            }
        }
        out
    }

    /// 节点号 `node` 对应的节点（根占 `0..roots.len()`，子目录是 `roots.len() + i`）。
    fn node_at(&self, node: usize) -> Option<&Node> {
        match node.checked_sub(self.roots.len()) {
            Some(index) => self.nodes.get(index),
            None => self.roots.get(node),
        }
    }

    pub fn row(&self, row: usize) -> Option<TreeRow> {
        let count = row.checked_add(1)?;
        self.rows(count).get(row).cloned()
    }

    /// **F2-1**：`path` 是第几行（屏幕行序；找不到 = `None`）。
    ///
    /// # 为什么它比「`rows(MAX)` 再 `position`」好
    ///
    /// 后者给每一行 clone 一个 `String`（2 万个文件的目录 = 2 万次分配），而且
    /// 每次刷新都要重来一遍。这里只做**路径比较**并**找到就停**，不给任何一行
    /// 造 `TreeRow` —— 选中项的「身份」是路径，行号只是这一帧的坐标。
    ///
    /// 行序与 [`Tree::rows`] 同一条 DFS 前序（根之间按 `roots` 的顺序，孩子按
    /// `children` 的顺序），所以两者给出的下标一致。
    pub fn row_index_of(&self, path: &Path) -> Option<usize> {
        let mut row = 0usize;
        for root in &self.roots {
            if root.path == path {
                return Some(row);
            }
            row += 1;
            if !root.expanded {
                continue;
            }
            let mut stack: Vec<(&[Entry], usize)> = vec![(root.children.as_slice(), 0)];
            while let Some((slice, next)) = stack.pop() {
                let Some(entry) = slice.get(next) else {
                    continue;
                };
                // 先把自己（下一个兄弟）放回去，再压孩子 —— 顺序仍是前序。
                stack.push((slice, next + 1));
                if entry.path == path {
                    return Some(row);
                }
                row += 1;
                if let Some(child) = entry.node.and_then(|node| self.node_at(node)) {
                    if child.expanded {
                        stack.push((child.children.as_slice(), 0));
                    }
                }
            }
        }
        None
    }

    /// **F3-2**：某条路径的节点号（根 = `0..roots.len()`；子目录 = `roots.len()` + `nodes` 下标）。
    ///
    /// 菜单动作（折叠子树、按路径展开）需要它：路径是身份（F2-1），节点号是
    /// `Tree` 内部那套存储的索引 —— 两者之间的换算只允许有这一个出口。
    pub fn node_of_path(&self, path: &Path) -> Option<usize> {
        self.node_of(path)
    }

    /// 某条路径的节点号（根 = `0..roots.len()`；子目录 = `roots.len()` + `nodes` 下标）。
    fn node_of(&self, path: &Path) -> Option<usize> {
        if let Some(index) = self.roots.iter().position(|n| n.path == path) {
            return Some(index);
        }
        self.nodes
            .iter()
            .position(|n| n.path == path)
            .map(|i| self.roots.len() + i)
    }

    /// 把节点号 `node`（根 = `0..roots.len()`；子目录 = `roots.len() + i`）的路径取出来。
    ///
    /// 命中测试之后、真正打开文件/展开目录时要用它。
    ///
    /// 生产路径直接用 `TreeRow::path`（线性化时已经带上了），所以这里目前是
    /// 测试与将来「恢复上次展开状态」那条路径的入口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn path_of(&self, node: usize) -> Option<&Path> {
        match node.checked_sub(self.roots.len()) {
            Some(index) => self.nodes.get(index).map(|n| n.path.as_path()),
            None => self.roots.get(node).map(|n| n.path.as_path()),
        }
    }

    /// 把「某一层里那个路径的项」的节点号回写进 `Entry::node`。
    ///
    /// # 为什么每次 `read_layer` 之后都要做一遍
    ///
    /// 一个目录可能被**重读**（[`Tree::reload`] / [`Tree::reload_root`] 与将来的
    /// 文件监视器）。重读会造出一批 `node: None` 的新 `Entry`，而屏幕上的节点号
    /// 必须还指得回原来的节点 —— 否则「刷新之后点目录没反应」。这一步是
    /// `O(孩子数 × 已登记子目录数)`，只在刷新那一刻发生。
    fn relink(&mut self) {
        // 先把「路径 → 节点号」收集成一张表（避免边遍历边可变借用的麻烦）。
        // 根先入表：一个根的路径也可能出现在另一个已展开目录的孩子里（防御
        // 嵌套根；`Workspace::add_root` 已经在源头拒绝，但树是独立类型）。
        let ids: Vec<(PathBuf, usize)> = self
            .roots
            .iter()
            .enumerate()
            .map(|(i, n)| (n.path.clone(), i))
            .chain(
                self.nodes
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.path.clone(), self.roots.len() + i)),
            )
            .collect();
        let root_paths: Vec<PathBuf> = self.roots.iter().map(|n| n.path.clone()).collect();
        for slot in self
            .roots
            .iter_mut()
            .flat_map(|n| n.children.iter_mut())
            .chain(self.nodes.iter_mut().flat_map(|n| n.children.iter_mut()))
        {
            if let Some(index) = root_paths.iter().position(|path| *path == slot.path) {
                slot.node = Some(index);
                continue;
            }
            slot.node = ids.iter().find(|(p, _)| *p == slot.path).map(|(_, i)| *i);
        }
    }

    /// 节点号 `node` 展开着吗（根按自己的 `expanded` 判）。
    ///
    /// 与 [`Tree::path_of`] 同一类：生产路径从 `TreeRow::expanded` 直接读，
    /// 这个访问器供测试与诊断使用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_expanded(&self, node: usize) -> bool {
        self.node_at(node).is_some_and(|n| n.expanded)
    }

    /// 把一个**还没进树的**子目录登记成节点，返回它的节点号。**零次 IO。**
    ///
    /// # 幂等
    ///
    /// 同一个路径第二次登记返回原来那个号 —— 否则「折叠 → 展开 → 又点一次箭头」
    /// 会让 `nodes` 里涨出重复节点，而屏幕上行序会跟着重复。
    ///
    /// # 它顺手回写父层的 `Entry::node`
    ///
    /// 登记之后，父节点那一项就知道自己的孩子是哪个节点号了。回写是 `O(父层孩子数)`
    /// 的一次线性扫描，**只在点击那一刻**发生 —— 相对之下，若让每帧的
    /// [`Tree::rows`] 按路径反查，同样的一次扫描会乘以一屏的行数再乘以每秒的帧数。
    ///
    /// 找不到父项（比如调用方给的 `parent` 不是已经展开过的目录）时**不回写**，
    /// 而不是报错：那样 `rows` 仍会按路径... 不，它不会 —— 所以那种情况下这一行
    /// 会显示成「点了没有反应」的文件样式。调用方（`app`）只会对
    /// [`Tree::rows`] 给出的目录行调本函数，而那种行一定在某个父层的 `children` 里
    /// 或就是根本身，所以这条分支在正常路径上不可达。
    pub fn intern(&mut self, path: PathBuf, name: String, depth: u32) -> usize {
        if let Some(existing) = self.node_of(&path) {
            return existing;
        }
        // **F1-1**：`rel` 与 `rules` 在**第一次读这一层**时才用得上（见 `read_layer`）；
        // 这里给的是「父级那一份」的保守初值：`rel` 由父节点的 `rel` + 名字拼出来，
        // 找不到父节点（正常路径不可达）时退回空串 —— 空串 = 只看根级 `.gitignore`，
        // 是**少排除**的方向，不会把一个用户能看到的文件藏起来。
        let (rel, rules) = self.inherit_for(&path);
        self.nodes.push(Node {
            path: path.clone(),
            name,
            depth,
            expanded: false,
            children: Vec::new(),
            error: None,
            rel,
            rules,
        });
        // 节点号 = 根数 + 这个节点在 `nodes` 里的下标（单根时第一个子目录是 1）。
        let id = self.roots.len() + self.nodes.len() - 1;
        self.link_child(&path, id);
        id
    }

    /// **F1-1**：一个目录**从它的祖先那里**继承到的 `(相对根的路径, 生效中的规则)`。
    ///
    /// # 为什么按「最长前缀」找父节点，而不是在 `Node` 里存父指针
    ///
    /// `Tree` 刻意不维护父子指针（见 `Tree::nodes` 的文档：屏幕行序是线性化出来的，
    /// 维护一棵真树只会让折叠变成引用计数）。这里要找的信息只有「谁是我的父目录」，
    /// 而它等价于「哪个已展开节点的路径是我最长的真前缀」—— 一次线性扫描，
    /// 并且只在**第一次展开一个目录**（以及每次刷新重读它）时发生，不在每帧。
    ///
    /// 找不到父节点时返回空规则：那意味着这棵树里没有任何一层 `.gitignore` 提到它，
    /// 而「不排除」永远比「误排除」安全。
    fn inherit_for(&self, path: &Path) -> (String, std::sync::Arc<crate::gitignore::Gitignore>) {
        let mut best: Option<(&Node, &Node)> = None; // (最短前缀的祖先, 所属根)
        let mut best_len = 0usize;
        for root in &self.roots {
            if root.path == path || !path.starts_with(&root.path) {
                continue;
            }
            if root.path.as_os_str().len() >= best_len {
                best_len = root.path.as_os_str().len();
                best = Some((root, root));
            }
        }
        for node in &self.nodes {
            if node.path == path || !path.starts_with(&node.path) {
                continue;
            }
            if node.path.as_os_str().len() > best_len {
                best_len = node.path.as_os_str().len();
                match self.roots.iter().find(|r| path.starts_with(&r.path)) {
                    Some(root) => best = Some((node, root)),
                    None => return (String::new(), node.rules.clone()),
                }
            }
        }
        let Some((parent, root)) = best else {
            return (
                String::new(),
                std::sync::Arc::new(crate::gitignore::Gitignore::new()),
            );
        };
        (rel_between(&root.path, path), parent.rules.clone())
    }

    /// 把节点号 `id` 回写到「某一层的孩子里那个路径等于 `path` 的项」。
    ///
    /// 先看每个根这一层，再看每个已展开节点 —— 两种可能，`O(孩子数)` 一次。
    fn link_child(&mut self, path: &Path, id: usize) {
        // 常见的两种情形：父是某个根、或父是某个展开着的节点。
        for slot in self
            .roots
            .iter_mut()
            .flat_map(|n| n.children.iter_mut())
            .chain(self.nodes.iter_mut().flat_map(|n| n.children.iter_mut()))
        {
            if slot.path == path {
                slot.node = Some(id);
                return;
            }
        }
    }
}

/// **F1-5**：一次「在树里定位」的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reveal {
    /// 目标在行列表里的下标（`None` = 没定位到，`error` 里有原因）。
    pub row: Option<usize>,
    /// 这次定位读了几层目录（给状态栏的「已展开 N 层」）。
    pub reads: usize,
    /// 没定位到时的人话原因。
    pub error: Option<String>,
}

/// **F1-5**：定位最多往下展开几层。
///
/// 64 层远超人会手点的深度，而它挡的是「一个奇怪的深目录树把定位变成一次深扫」。
pub const REVEAL_MAX_DEPTH: usize = 64;

/// **F2-2**：过滤最多命中多少行（超过就截断并如实说明）。
///
/// 500 是「一屏 30 行 × 16 屏」：再多的命中用户也不会翻，而它们会让过滤后的
/// 行列表变成一个新的「大目录」——那正是本项不想制造的东西。
pub const FILTER_MAX_HITS: usize = 500;

/// **F2-2**：一次过滤的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filtered {
    /// 保留的行：命中项 + 它们的祖先链（顺序与输入一致）。
    pub rows: Vec<TreeRow>,
    /// 命中的行数（不含为了保留结构而补上的祖先）。
    pub hits: usize,
    /// 命中超过上限而被截断了。
    pub truncated: bool,
}

/// **F2-2**：按名字片段过滤**已加载的行**（不读盘）。
///
/// # 三条规则
///
/// 1. **只匹配已经读进树的行**：过滤不展开任何目录、不建索引 —— 想要"整个仓库"的人
///    应该用 `Ctrl+P` / `Ctrl+Shift+F`。这条由调用方（`app`）保证「零次 `read_dir`」，
///    本函数天然不碰 IO；
/// 2. **命中项连同祖先链一起保留**：否则一屏里全是缩进乱的孤立文件名，用户看不出
///    它在哪个目录里；
/// 3. **大小写不敏感的子串**：与 `sidebar.show_hidden` 之外的所有"找东西"入口同一口径。
///
/// 截断只截「命中」，不截祖先：一条命中在截断点之后被丢弃时，它的祖先也不会留下
/// —— 保留一棵只有目录没有内容的树没有意义。
pub fn filter_rows(rows: &[TreeRow], needle: &str, max_hits: usize) -> Filtered {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return Filtered {
            rows: rows.to_vec(),
            hits: 0,
            truncated: false,
        };
    }
    let mut keep = vec![false; rows.len()];
    // 每一层最近一次出现的行下标（祖先链的来源）。
    let mut last_at_depth: Vec<Option<usize>> = Vec::new();
    let mut hits = 0usize;
    let mut truncated = false;
    for (index, row) in rows.iter().enumerate() {
        let depth = row.depth as usize;
        if last_at_depth.len() <= depth {
            last_at_depth.resize(depth + 1, None);
        }
        let matched = row.name.to_lowercase().contains(&needle);
        if matched {
            if hits >= max_hits {
                truncated = true;
                break;
            }
            hits += 1;
            keep[index] = true;
            // 祖先链：0..depth 每一层最近的那一行。
            for slot in last_at_depth.iter().take(depth).flatten() {
                keep[*slot] = true;
            }
        }
        last_at_depth[depth] = Some(index);
    }
    let rows = rows
        .iter()
        .enumerate()
        .filter(|(index, _)| keep[*index])
        .map(|(_, row)| row.clone())
        .collect();
    Filtered {
        rows,
        hits,
        truncated,
    }
}

/// 根行显示的**文字**（`error` 时追加 `（不可读）`，见 [`Tree::rows`]）。
///
/// 单根正常时它与 `Node::name` 逐字节相同 —— 「单根逐字节等价」不允许这里多出
/// 一个字符。
fn root_row_name(root: &Node) -> String {
    if root.error.is_some() {
        format!("{}（不可读）", root.name)
    } else {
        root.name.clone()
    }
}

/// 屏幕上的**一行**（一个已展开目录的一个孩子，或者根）。
///
/// `node` 是「这一行如果是目录，它对应的节点号」：`None` 表示它是文件（没有节点）。
///
/// # 为什么名字是 `String`（拥有）而不是 `&'a str`
///
/// 一个展开了 2 万文件的目录，若每帧都线性化全部行，clone 2 万个名字就是几百 KB
/// 的复制。但 `Tree::rows(max)` **只线性化到 `max` 行为止**（绘制只要一屏），
/// 所以真实的复制量是「一屏 30 个短字符串」—— 微秒量级。换来的两个好处：
///
/// 1. 线性化不需要按路径反查节点（见 [`Entry::node`]）；
/// 2. `TreeRow` 不再有生命周期参数，于是 `app::paint` 可以把它放进一个
///    `AppState` 的字段里（窗口过程那一侧是 `'static` 的）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// 显示名。
    pub name: String,
    /// 缩进层级（根的孩子 = 1）。
    pub depth: u32,
    /// 是目录吗（画箭头 / 点击展开）。
    pub is_dir: bool,
    /// 目录且展开着吗（箭头 `▾` 而不是 `▸`）。
    pub expanded: bool,
    /// 节点号（根 = `0..roots.len()`；子目录 = `roots.len()` + `nodes` 下标；文件 = `None`）。
    pub node: Option<usize>,
    /// 完整路径（点它时用它打开 / 展开）。
    pub path: PathBuf,
    /// 这一行是不是「读这一层时出错了」的提示（画成错误色）。
    pub error: Option<String>,
}

/// 读**一层**并排好序。**本模块唯一**调用 `DirReader::read_dir` 的地方。
///
/// 抽成自由函数（而不是 `Tree` 的方法）是为了让「一次读 = 一次调用」这件事
/// 在源码上可见：`grep read_layer` 出来的两个调用点各对应一次展开。
///
/// # F1-1：`.gitignore` 判据挂在这里
///
/// 读一层的成本现在是「**一次** `read_dir` + **零或一次** `.gitignore` 读取」：
///
/// - 「这一层有没有 `.gitignore`」**不额外 stat** —— 它就在 `read_dir` 的结果里
///   （只是随后被隐藏项过滤掉，所以用户看不到它，但它确实出现了）；
/// - 有才读，读完叠在**父级规则**上（[`DirReader::read_config`]，计数在
///   [`CFG_READS`]）。于是 `FS_READS` 的增量仍然恰好是 1，铁律 2 的台阶没变。
///
/// 关掉设置 `tree.respect_gitignore` 时整段短路：规则对象原样继承、不做匹配
/// （`app` 的 live arm 会把建好的树丢掉重建，所以「关掉后立刻能看见被忽略的项」
/// 不需要在这里每帧看一次开关）。
fn read_layer(
    fs: &impl DirReader,
    dir: &Path,
    rel: &str,
    parent_rules: &std::sync::Arc<crate::gitignore::Gitignore>,
    respect: bool,
) -> LayerRead {
    let raw = match fs.read_dir(dir) {
        Ok(raw) => raw,
        Err(e) => {
            return LayerRead {
                entries: Err(e.to_string()),
                rules: parent_rules.clone(),
            };
        }
    };
    // 这一层有 `.gitignore` 吗 —— 答案已经在这份 `read_dir` 的结果里。
    let has_cfg = raw
        .iter()
        .any(|(name, is_dir)| !*is_dir && name == ".gitignore");
    let rules = if respect && has_cfg {
        match fs.read_config(&dir.join(".gitignore")) {
            Some(bytes) => {
                let mut layered = (**parent_rules).clone();
                layered.layer(&bytes, rel);
                std::sync::Arc::new(layered)
            }
            // 读不了（权限 / 竞态删除）：按「没有这一层规则」处理，不是错误 ——
            // 一个读不到的 `.gitignore` 不该让整个目录变成「打不开」。
            None => parent_rules.clone(),
        }
    } else {
        parent_rules.clone()
    };
    let mut out: Vec<Entry> = raw
        .into_iter()
        // **P4**：默认不显示隐藏项（点开头的名字）。开关是进程级的，改设置后
        // 下一次读目录就生效；`app` 的 live arm 会把已建好的树丢掉以便立即重读。
        .filter(|(name, _)| show_hidden() || !name.starts_with('.'))
        // **F1-1**：被 `.gitignore` 排除的条目在树里也不出现（与项目搜索同一判据）。
        .filter(|(name, is_dir)| !respect || rules.matched(&join_rel(rel, name), *is_dir) != Some(true))
        .map(|(name, is_dir)| {
            // 路径由父目录 + 名字拼出来 —— **不**用 `entry.path()`，
            // 因为 `DirReader` 的契约里只有名字（测试替身没有 `DirEntry`）。
            let path = dir.join(&name);
            Entry::plain(name, is_dir, path)
        })
        .collect();
    sort_entries(&mut out);
    LayerRead {
        entries: Ok(out),
        rules,
    }
}

/// [`read_layer`] 的结果：这一层的条目（或错误）**以及**这一层生效中的规则。
///
/// 两者必须一起返回：规则是**读这一层时**顺带算出来的，调用方（`Tree`）要把它们
/// 存进节点，供子目录继承 —— 分开返回会让「谁负责存规则」出现两个答案。
struct LayerRead {
    entries: Result<Vec<Entry>, String>,
    rules: std::sync::Arc<crate::gitignore::Gitignore>,
}

/// 根相对路径的拼接：`("", "src") → "src"`、`("src", "main.rs") → "src/main.rs"`。
fn join_rel(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_string()
    } else {
        format!("{rel}/{name}")
    }
}

/// `path` 相对 `root` 的 `/` 分隔路径（`path == root` 时是空串）。
fn rel_between(root: &Path, path: &Path) -> String {
    let Ok(rest) = path.strip_prefix(root) else {
        return String::new();
    };
    let mut out = String::new();
    for component in rest.components() {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(&component.as_os_str().to_string_lossy());
    }
    out
}


// ══════════════════════════════════════════════════════════════════════
// 3. 布局与命中（几何只有这一条链）
// ══════════════════════════════════════════════════════════════════════

/// 侧边栏的默认逻辑宽度（96 DPI）。
///
/// 240 px 在 200% 下是 480 px —— 正好装得下「`crates/shell/src/documents.rs`」
/// 这种两节路径的尾巴（用 `DT_END_ELLIPSIS` 从左截会保住文件名，见
/// `view::draw_tree_panel`）。再窄就会让 `▸ documents.rs` 之外什么都看不见，
/// 那种树没有导航价值。
pub const PANEL_WIDTH: i32 = 240;

/// **P4**：设置项 `sidebar.show_hidden` 的当前值（启动装一次；改设置立即生效）。
static SHOW_HIDDEN: AtomicBool = AtomicBool::new(false);

/// 侧栏是否显示隐藏文件（点开头的名字）；缺省不显示。
pub fn show_hidden() -> bool {
    SHOW_HIDDEN.load(Ordering::Relaxed)
}

/// 装「侧栏显示隐藏文件」开关。
pub fn set_show_hidden(on: bool) {
    SHOW_HIDDEN.store(on, Ordering::Relaxed);
}

/// 侧边栏的最小宽度（再窄就拖不动了，也点不准）。
pub const MIN_PANEL_WIDTH: i32 = 120;

/// **P4**：设置项 `sidebar.width` 的当前值（启动装一次；改设置立即生效）。
///
/// # 为什么是进程级
///
/// 绘制与**命中**都经过 [`panel_width`]（`app` 把 `stats.tree_panel_width` 写进
/// `AppState`，鼠标路径再读回来）。两处读同一个数，才不会被用户点到「已经变窄的
/// 正文」上。
static PANEL_WIDTH_SETTING: AtomicI32 = AtomicI32::new(PANEL_WIDTH);

/// 当前侧边栏宽度（夹在 120–600；窗口再窄由 [`panel_width`] 继续夹）。
pub fn panel_width_setting() -> i32 {
    PANEL_WIDTH_SETTING
        .load(Ordering::Relaxed)
        .clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH)
}

/// 装当前侧边栏宽度。
pub fn set_panel_width(width: i32) {
    PANEL_WIDTH_SETTING.store(
        width.clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH),
        Ordering::Relaxed,
    );
}

/// 侧边栏的最大宽度。
///
/// 上限存在的理由与标签栏不同：它是「不能吃掉正文」。窗口宽 800 px 时若面板
/// 占 700，正文只剩一行两列 —— 用户会以为编辑器坏了。上限取客户区宽的一半
/// （在 [`layout`] 里算），这里只是「按 96 DPI 一个合理的硬顶」。
pub const MAX_PANEL_WIDTH: i32 = 640;

/// 一个逻辑矩形（客户区坐标，物理像素 —— 由 `layout` 乘好 `scale`）。
///
/// 与 `tabbar::TabRect` 同一条纪律：**不用 `RECT`**（那是 Win32 类型），
/// 于是本模块能在不引入 windows crate 的单测里被断言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TreeRect {
    /// 左缘（含）。
    pub left: i32,
    /// 上缘（含）。
    pub top: i32,
    /// 右缘（不含）。
    pub right: i32,
    /// 下缘（不含）。
    pub bottom: i32,
}

impl TreeRect {
    /// 宽度（可能为 0）。
    ///
    /// 与 `tabbar::TabRect::width` 同一个用途：单测表达「面板多宽」那条许诺的入口。
    #[allow(dead_code)]
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 高度（可能为 0）。
    #[allow(dead_code)]
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// 命中的点是否落在**内部**（左闭右开、上闭下开）。
    ///
    /// 与 `tabbar::TabRect::contains` 逐字相同 —— 两个边界归属必须唯一，
    /// 否则相邻两行的交界处会同时命中（或都不命中）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 行高提示（逻辑像素）。
///
/// # 为什么它只是「提示」
///
/// [`layout`] 的 `row_height` 参数**由调用方给**，而不是本模块自己乘缩放 ——
/// 因为真正画出来的行高来自 GDI 的 `GetTextMetricsW`（`tmHeight`，200% 下是
/// 36 px 而不是 40），那个数只有绘制层拿得到。所以本模块接受一个已经算好的
/// 物理像素高度，而这里是「按 96 DPI 该多的行高」的参考值 —— 它同时是
/// `view::LINE_HEIGHT` 的同值副本（本模块不许依赖 `view`，见
/// `scale_px` 的文档）。
#[allow(dead_code)]
pub const ROW_HEIGHT_HINT: i32 = 20;

/// 一行的缩进步长（逻辑像素）。
pub const INDENT_STEP: i32 = 14;

/// 一帧的侧边栏布局。
///
/// 与 `tabbar::TabLayout` 同一个用法：`app::paint` 照着它画，`app::apply_click`
/// 照着它测 —— **两者用的是同一个值**，于是「点到的行」与「看到的行」不可能偏。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TreeLayout {
    /// 整块面板（`None` = 这一帧不画侧边栏）。
    pub panel: Option<TreeRect>,
    /// 每一行的矩形（长度 = 这一帧可见的行数）。
    pub rows: Vec<TreeRect>,
    /// 这一帧从第几行开始画（滚动后的行号；0 = 从根开始）。
    pub first_row: usize,
    /// **F1-2**：顶栏那一格（`None` = 这一帧没有顶栏）。
    ///
    /// 它在 `panel.top .. rows[0].top` 之间；[`layout_in`] 的 `header_height` 为 0
    /// 时是 `None` —— 于是「不画顶栏」与「顶栏高 0」在命中上也是同一个值。
    pub header: Option<TreeRect>,
}

impl TreeLayout {
    /// 这一帧画不画侧边栏。
    ///
    /// 生产路径不调它（`paint` 判 `frame.tree.is_some()`，而 `frame.tree` 就是
    /// 这一帧的布局）—— 它是单测里「关掉侧边栏就没有面板」那条断言的入口，
    /// 与 `tabbar::TabLayout::is_visible` 同一个用法。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_visible(&self) -> bool {
        self.panel.is_some()
    }

    /// 正文 / 标签栏 / 顶部通道从哪个 x 开始。
    ///
    /// **这是侧边栏与那些组件之间唯一的关系表达式**：侧边栏开着时它们全部右移，
    /// 关着时回到 0。返回 0 与「侧边栏不存在」是同一个值 —— 于是关掉侧边栏之后
    /// 绘制路径与 2.1 之前**逐字节相同**（没有一个 `if` 分支要经过）。
    pub fn right_edge(&self) -> i32 {
        self.panel.map(|p| p.right).unwrap_or(0)
    }

    /// 某个 `(x, y)` 落在第几行里（屏幕行序，含 `first_row` 偏移）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| i + self.first_row)
    }

    /// **F1-2**：顶栏上一个按钮的宽度（物理像素）。
    ///
    /// 取「顶栏高」的方形：顶栏本来就占一行，方形按钮既不会让顶栏变高，也不会
    /// 在窄窗口下把标题挤没（240 dp 的面板里两个 20 dp 的方块是 1/6 宽）。
    /// 顶栏不存在时返回 0（调用方据此不画按钮）。
    pub fn header_button_width(&self) -> i32 {
        match self.header {
            Some(header) => (header.bottom - header.top).max(0),
            None => 0,
        }
    }
}

/// 一次点击命中侧边栏的什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeHit {
    /// **F1-2**：点在顶栏上（标题 / 刷新 / 全部折叠）。
    ///
    /// 顶栏原来是一格**画了预留、没人画、点了被吞掉**的空白（见 D2）。现在它有三个
    /// 可判定的区域：左半边是标题（吞掉），右边两个方块是按钮。
    Header(HeaderHit),
    /// 点在第 `index` 行（**屏幕行序** = 含 `first_row` 偏移）。
    ///
    /// 是不是目录、展开还是折叠，由调用方拿这一行去问 `Tree::rows` 的结果 ——
    /// 本模块不在命中测试里做那个决定（那需要知道 `Tree`，而 `hit_test` 只认 `TreeLayout`）。
    Row(usize),
    /// 点在面板里、但不在任何一行上（行号槽右侧的空白、面板底部、行与行之间）——
    /// **吞掉**这次点击，不动正文光标。
    Gap,
    /// 不在面板里（或者这一帧没画面板）—— 交给标签栏 / 正文的命中测试。
    None,
}

/// **F1-2**：顶栏里的三个区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderHit {
    /// 标题（根名 / 根数）—— 点了什么也不做，但**不许漏进正文**。
    Title,
    /// `⟳`：重读已加载层（不是全树重扫）。
    Refresh,
    /// `⊟`：把全部根折起来（孩子留着，再展开零 IO）。
    CollapseAll,
}

/// 算一帧的侧边栏布局。
///
/// # 输入
///
/// - `rows`：这一帧要画的行（由 `Tree::rows(max)` 产出，可能长于屏幕上放得下的行数）。
/// - `client_height`：客户区高度（物理像素）。
/// - `status_height`：状态栏高度（**物理像素** —— 侧边栏不进状态栏那一条）。
/// - `header_height`：侧边栏顶部标题条的高度（物理像素；`0` = 不要标题条）。
/// - `width`：侧边栏宽度（物理像素，由调用方按 `PANEL_WIDTH × scale` 与窗口宽夹出来）。
/// - `scroll_rows`：从第几行开始画（侧边栏自己的滚动，本批次只支持 0 与键盘翻页）。
/// - `row_height`：行高（物理像素）。
///
/// # 为什么行矩形只算「放得下的那几行」
///
/// `rows.len()` 可能是一屏的几十倍（一个 2 万文件的目录）。全部算出来意味着
/// 每帧分配 2 万个 `TreeRect`（每个 16 字节 = 320 KB）。所以本函数**只给放得下的
/// 那些行分配矩形** —— 于是「布局成本」与仓库大小无关，只与窗口高度有关。
///
/// # 第一次绘制是 0 行
///
/// 面板可以开着而树还没 `open`（`Ctrl+B` 打开侧边栏那一刻）：`rows` 为一个根行
/// （`Tree::rows` 恒给根），所以「开着但只有根」是画得出来的 —— 不会有「空白面板」
/// 那种「程序坏了」的观感。
/// [`layout_in`] 的经典入口：面板从客户区 `y = 0` 起（classic 那条路径）。
#[cfg_attr(not(test), allow(dead_code))]
pub fn layout(
    rows: &[TreeRow],
    client_height: i32,
    status_height: i32,
    header_height: i32,
    width: i32,
    scroll_rows: usize,
    row_height: i32,
) -> TreeLayout {
    layout_in(
        rows,
        client_height,
        status_height,
        header_height,
        width,
        scroll_rows,
        row_height,
        0,
    )
}

/// **阶段六批次 3**：与 [`layout`] 相同，但面板从 `top_offset` 起。
///
/// `top_offset` 是 `ChromeRects::body.top`（modern 下三条 chrome 带的总高）。
/// classic 传 0，于是与阶段六之前逐字节相同。侧边栏必须让出 chrome ——
/// 否则它会盖住标题行 / 菜单栏（PLAN §4.3 第一条「最容易漏」）。
pub fn layout_in(
    rows: &[TreeRow],
    client_height: i32,
    status_height: i32,
    header_height: i32,
    width: i32,
    scroll_rows: usize,
    row_height: i32,
    top_offset: i32,
) -> TreeLayout {
    if width <= 0 || client_height <= 0 {
        return TreeLayout::default();
    }
    let bottom = (client_height - status_height).max(0);
    let base = top_offset.max(0).min(bottom);
    let top = (base + header_height.max(0)).min(bottom);
    let panel = TreeRect {
        left: 0,
        top: base,
        right: width,
        bottom,
    };
    let row_h = row_height.max(1);
    let body = (bottom - top).max(0);
    let capacity = (body / row_h) as usize;
    let mut rects = Vec::with_capacity(capacity);
    let mut y = top;
    // `rows` 是**这一帧要画的行**（可能只是一屏的子集），所以矩形数不得超过它 ——
    // 否则「点在第 7 行」会命中一个不存在的行（屏幕上没有那一行）。
    // `rows` 已经是从 `scroll_rows` 起的一页；这里只限制这一页的真实长度。
    let n = capacity.min(rows.len());
    for _ in 0..n {
        if y + row_h > bottom {
            break;
        }
        rects.push(TreeRect {
            left: 0,
            top: y,
            right: width,
            bottom: y + row_h,
        });
        y += row_h;
    }
    TreeLayout {
        panel: Some(panel),
        rows: rects,
        first_row: scroll_rows,
        // **F1-2**：顶栏 = 面板顶部到第一行之间的那一条（`header_height == 0` 时没有）。
        header: if top > base {
            Some(TreeRect {
                left: panel.left,
                top: base,
                right: panel.right,
                bottom: top,
            })
        } else {
            None
        },
    }
}

/// 命中测试：客户区坐标 `(x, y)` 落在侧边栏的哪里。
///
/// 与 `tabbar::hit_test` 同一个形状与同一条纪律（见那里的文档）：只认已经算好的
/// [`TreeLayout`]，于是「看到的位置」与「点到的位置」共用一个布局值。
pub fn hit_test(layout: &TreeLayout, x: i32, y: i32) -> TreeHit {
    let Some(panel) = layout.panel else {
        return TreeHit::None;
    };
    if !panel.contains(x, y) {
        return TreeHit::None;
    }
    // **F1-2**：顶栏先问（它压在行区之上，且行区从它下沿才开始 —— 只有一个答案）。
    if let Some(header) = layout.header {
        if header.contains(x, y) {
            let button = layout.header_button_width();
            if button > 0 {
                // 从右往左数：最右是「全部折叠」，它左边是「刷新」，其余是标题。
                if x >= header.right - button {
                    return TreeHit::Header(HeaderHit::CollapseAll);
                }
                if x >= header.right - 2 * button {
                    return TreeHit::Header(HeaderHit::Refresh);
                }
            }
            return TreeHit::Header(HeaderHit::Title);
        }
    }
    match layout.row_at(x, y) {
        Some(i) => TreeHit::Row(i),
        // 在面板里、但不在任何一行上：吞掉（与标签栏的间隙同一条理由 ——
        // 点歪 1 px 不该让光标跳到正文）。
        None => TreeHit::Gap,
    }
}

/// 侧边栏宽度：把 `PANEL_WIDTH × scale` 夹进 `[MIN, min(MAX, 客户区宽/2)]`。
///
/// 抽成函数是因为「窗口很窄时侧边栏也不能吃掉正文」这条约束必须只有一处 ——
/// 写在 `layout` 里会让它和「行矩形怎么算」混在一个函数里，写在 `app` 里会让
/// 单测够不着。
pub fn panel_width(client_width: i32, scale: f32) -> i32 {
    panel_width_for(panel_width_setting(), client_width, scale)
}

/// [`panel_width`] 的纯内核：给定「想要的逻辑宽度」，按窗口与缩放夹出一个像素宽。
///
/// 拆出来是为了让「设置改了」「窗口很窄」这两件事可以分别测，而不用改进程级
/// 设置值（那会让并行的绘制测试互相踩）。
pub fn panel_width_for(want_v96: i32, client_width: i32, scale: f32) -> i32 {
    if client_width <= 0 {
        return 0;
    }
    let want = scale_px(want_v96, scale);
    let min = scale_px(MIN_PANEL_WIDTH, scale);
    let max = scale_px(MAX_PANEL_WIDTH, scale).min(client_width / 2);
    // 窗口窄到连 `min` 都不该占（客户区 < 2×min）：退化成客户区的一半，
    // 而不是硬塞 `min` —— 那样正文会一个字都不剩。
    if max < min {
        return (client_width / 2).max(0);
    }
    want.clamp(min, max)
}

/// 把逻辑像素乘上缩放系数（与 `view::scale_px` / `tabbar` 里那个副本同一个口径）。
///
/// 复制一份而不是复用 `view::scale_px`：那个是 `pub(crate)`，用它会让本模块
/// 依赖 `view`（进而依赖 Win32 的类型）—— 而本模块的整条价值就在于「零 Win32」。
fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

/// 一行的缩进左缘（物理像素）：`INDENT_STEP × depth × scale`。
///
/// 绘制与命中都要它（点击时判「点在哪一行」不需要它，但绘制文本时要）。
/// 单独一个函数是为了让两个调用点不可能有两个口径。
pub fn row_indent(depth: u32, scale: f32) -> i32 {
    scale_px(INDENT_STEP, scale) * depth as i32
}

// ══════════════════════════════════════════════════════════════════════
// 4. 测试
// ══════════════════════════════════════════════════════════════════════

/// **批次 2.1 的验收入口**：把「展开一个目录」这件事按**生产形状**跑一遍并计时。
///
/// # 为什么是一个 `pub` 函数而不是一段测试代码
///
/// 验收要求「展开一个目录 < 50 ms」，而这件事的可信度取决于它测的是**同一条代码**：
/// `RealFs::read_dir` → `sort_entries` → `Vec<Entry>`。测试里造一份等价逻辑只能
/// 证明「一个类似的函数很快」，不能证明「用户按下去那一下很快」。
///
/// 所以这里把它摊成一个纯函数：给定目录，返回 `(条目数, 展开耗时)` ——
/// 单测（`expanding_a_thousand_file_directory_is_under_50ms`）与
/// `--startuptime` 的诊断都用它，于是「测到的数」与「跑到的路」是同一条。
///
/// # 它**不做**什么
///
/// 不建树、不分配节点、不碰 GDI：那些都在 [`Tree::toggle`] 的调用方那一侧，
/// 而它们的成本与**屏幕高度**有关、与目录大小无关（见 [`layout`] 的文档）。
/// 于是这个数字就是「展开一层」的下界与主项。
pub fn time_expand(dir: &Path, fs: &impl DirReader) -> (usize, std::time::Duration) {
    let t0 = std::time::Instant::now();
    // 不遵守 `.gitignore`（`respect = false`）：这一条量的是「读一层目录」的成本，
    // 而规则匹配的成本有它自己的基准，混进来会让两个数都不可比。
    let read = read_layer(
        fs,
        dir,
        "",
        &std::sync::Arc::new(crate::gitignore::Gitignore::new()),
        false,
    );
    let entries = read.entries.unwrap_or_default();
    (entries.len(), t0.elapsed())
}

/// 让**所有**碰真实 `read_dir` 的测试串行 —— [`FS_READS`] 是进程级计数器。
///
/// # 为什么需要它（批次 2.2 修掉的一处假红）
///
/// 本模块的文档说「测试断言的是**差**，所以测试之间的先后顺序不影响结论」。
/// 那句对**顺序**成立，对**并发**不成立：`cargo test` 默认多线程，而
/// `opening_the_root_reads_exactly_one_directory` 断言差**恰好等于 1** ——
/// 同一时刻另一个测试调一次真实 `read_dir`，它就变成 2。
///
/// 直接打红它的是批次 2.2 新加的
/// `quickopen::tests::real_scanner_reads_one_layer_and_counts_the_read`（也是真实
/// `read_dir`）。实测在整包 `cargo test` 里大约五分之一的机会红，而单独跑永远绿 ——
/// 那正是「并行干扰」的指纹。
///
/// # 为什么它公开给别的模块
///
/// `quickopen` 的测试也用同一把锁：规则是「**任何**真实 `read_dir` 的测试都要串行」，
/// 而一条规则只有一处实现，比每个模块各写一把互不相干的锁可靠。碰 `FakeFs` /
/// `FakeScanner` 的测试**不**拿它，仍然全速并行。
///
/// # 为什么 poison 之后继续
///
/// 与项目其余测试锁同一条纪律：一个测试 panic 之后，后面的测试仍然应当跑完
/// （否则一条失败会变成一片「poisoned」）。
#[cfg(test)]
pub(crate) fn real_fs_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个可控的「文件系统」：路径 → 那一层的 `(名字, 是目录)`。
    ///
    /// # 为什么它**不**碰 [`FS_READS`]
    ///
    /// 这正是「零目录读取」那条断言能存在的前提：`RealFs` 会加一，本类型不加 ——
    /// 于是测试里数出来的增量一定来自生产实现。若哪天有人为了「方便测试」让替身
    /// 也加一，`opening_a_tree_reads_no_directory` 仍然绿（它用的是 `Tree::new`，
    /// 一次都不读），但 `expanding_a_directory_reads_exactly_one_directory`
    /// 会变成一声空响 —— 所以那条测试同时用 `RealFs` 读一次真目录来对拍。
    #[derive(Default)]
    pub(super) struct FakeFs {
        dirs: std::collections::HashMap<PathBuf, Vec<(String, bool)>>,
        /// 所有读都失败吗（测「打不开的子目录」那条路径）。
        fail: bool,
        /// **F1-1**：`.gitignore` 的内容（路径 → 文本）。
        cfg: std::collections::HashMap<PathBuf, String>,
        /// **F1-1**：这个替身被问过几次 `.gitignore`（**按实例**计数）。
        ///
        /// 不用进程级的 [`CFG_READS`]：并行跑的另一个测试也会读配置，全局计数
        /// 的增量因此不可能是确定值。实例计数让「展开一层读了几个配置文件」成为
        /// 一条**精确**断言。
        pub(super) cfg_reads: std::cell::Cell<u32>,
    }

    impl FakeFs {
        /// **F1-1**：给 `dir` 放一份 `.gitignore`（同时把它放进那一层的目录项里 ——
        /// 真实文件系统就是这样，而 `read_layer` 的「零额外 stat」正依赖这一点）。
        pub(super) fn with_gitignore(mut self, dir: &str, content: &str) -> Self {
            let dir_path = PathBuf::from(dir);
            let entries = self.dirs.entry(dir_path.clone()).or_default();
            if !entries.iter().any(|(name, _)| name == ".gitignore") {
                entries.push((".gitignore".to_string(), false));
            }
            self.cfg.insert(dir_path.join(".gitignore"), content.to_string());
            self
        }
        pub(super) fn with(mut self, path: &str, entries: &[(&str, bool)]) -> Self {
            self.dirs.insert(
                PathBuf::from(path),
                entries
                    .iter()
                    .map(|(n, d)| ((*n).to_string(), *d))
                    .collect(),
            );
            self
        }

        /// 造 `n` 个同级文件（按名字拼出来，`f0.rs` … `f{n-1}.rs`）。
        fn with_files(mut self, path: &str, n: usize) -> Self {
            let v = (0..n).map(|i| (format!("f{i:06}.rs"), false)).collect();
            self.dirs.insert(PathBuf::from(path), v);
            self
        }

        fn failing() -> Self {
            Self {
                dirs: Default::default(),
                fail: true,
                cfg: Default::default(),
                cfg_reads: std::cell::Cell::new(0),
            }
        }
    }

    impl DirReader for FakeFs {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
            if self.fail {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "拒绝访问",
                ));
            }
            Ok(self.dirs.get(path).cloned().unwrap_or_default())
        }

        /// **F1-1**：替身给出可控的 `.gitignore` 内容，并**按实例**计数 ——
        /// 于是「展开一层读了几个配置文件」这条断言在替身上是精确的。
        fn read_config(&self, path: &Path) -> Option<Vec<u8>> {
            self.cfg_reads.set(self.cfg_reads.get() + 1);
            self.cfg.get(path).map(|text| text.as_bytes().to_vec())
        }
    }

    fn tree() -> Tree {
        Tree::new(PathBuf::from("root"))
    }

    /// 一棵「根下有 3 项、其中 src 展开着 2 项」的树。
    fn opened_tree() -> (Tree, FakeFs) {
        let fs = FakeFs::default()
            .with(
                "root",
                &[("src", true), ("a.txt", false), ("zeta.md", false)],
            )
            .with("root/src", &[("main.rs", false), ("lib.rs", false)]);
        let mut t = tree();
        t.open(&fs);
        let src = t.intern(PathBuf::from("root/src"), "src".into(), 1);
        t.toggle(src, &fs);
        (t, fs)
    }

    /// 一屏 6 行（与 `opened_tree` 同形），供布局测试用。
    fn six_rows() -> Vec<TreeRow> {
        const NAMES: [&str; 6] = ["root", "src", "lib.rs", "main.rs", "a.txt", "zeta.md"];
        const DEPTHS: [u32; 6] = [0, 1, 2, 2, 1, 1];
        const IS_DIR: [bool; 6] = [true, true, false, false, false, false];
        (0..6)
            .map(|i| TreeRow {
                name: NAMES[i].to_string(),
                depth: DEPTHS[i],
                is_dir: IS_DIR[i],
                expanded: i <= 1,
                node: IS_DIR[i].then_some(i),
                path: PathBuf::from(NAMES[i]),
                error: None,
            })
            .collect()
    }

    // ══════════════════════════════════════════════════════════════════
    // 铁律 2：启动零目录读取（本批次的核心断言）
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn opening_a_tree_reads_no_directory() {
        // 断言的是**恰好 0**：必须与所有真实 `read_dir` 的测试共用 `real_fs_lock`，
        // 否则并行跑时别的测试加一就会让这条偶发红。
        let _fs = real_fs_lock();
        // 这条测试守的是 SPEC §4.1 的铁律 2 与 PLAN §4 的「本批唯一真正的风险点」。
        //
        // 它怎么才会红（三种「顺手读一下」的改法，都会让下面是 delta 从 0 变成 ≥ 1）：
        //   ① `Tree::new` 为了「知道根下有几项」调一次 `read_dir`；
        //   ② 有人把 `Tree::new` 改成顺手 `open(&RealFs)`；
        //   ③ `Tree::rows` / `layout` / `hit_test` 里出现任何一次读
        //      （比如「发现孩子是目录就提前展开」）。
        let before = fs_reads();
        let t = Tree::new(PathBuf::from("root-never-read"));
        // 建树之后，把「不需要读目录就能回答」的问题全都问一遍：
        let _ = t.root();
        let _ = t.root_node();
        let _ = t.is_open();
        let _ = t.expanded_count();
        let _ = t.is_expanded(0);
        let _ = t.path_of(0);
        let rows = t.rows(30);
        assert_eq!(rows.len(), 1, "没展开的树只有根那一行");
        let l = layout(&rows, 600, 34, 26, 240, 0, 20);
        let _ = hit_test(&l, 5, 5);
        let _ = panel_width(1600, 1.0);
        let _ = row_indent(3, 1.0);
        let after = fs_reads();
        assert_eq!(
            after - before,
            0,
            "建树 + 布局 + 命中 + 取可见行，一个目录都不许读（实测读了 {} 次）",
            after - before
        );
    }

    #[test]
    fn opening_the_root_reads_exactly_one_directory() {
        // 「只读一层」：展开根的增量必须是 **1**。读成 0 = 没读（树会是空的，
        // 用户以为仓库不存在）；读成 ≥ 2 = 递归/预读。
        //
        // 用**真的**目录（`RealFs`）而不是替身 —— 计数器只在生产实现里加。
        //
        // # ⚠️ 这条断言必须在**独占**的计数器下成立（批次 2.2 修掉的假红）
        //
        // `FS_READS` 是**进程级**的，而 `cargo test` 默认多线程并行。同一时刻
        // 另一个测试（同一个 bin 里用 `RealFs` 的那些）调一次 `read_dir`，这条
        // 断言就会读到 2 —— 那是**并行干扰**，不是递归。
        //
        // 2.1 的模块文档写着「测试断言它**前后两次的差**，所以测试之间的先后顺序
        // 不影响结论」—— 那句话对**顺序**成立，对**并发**不成立。批次 2.2 新增
        // 了一条 `quickopen::tests::real_scanner_reads_one_layer_and_counts_the_read`
        // （也是真实 `read_dir`），它让这条竞态从「偶发」变成「大约五分之一次」。
        //
        // 修法：拿一把本模块的测试锁，让**所有**碰 `RealFs` 的测试串行。
        // 不用 `--test-threads=1`（那会让整个 workspace 的 1124 条测试串行，
        // 21 秒变几分钟），也不用「放宽成 `delta <= 2`」（那就测不出递归了）。
        let _serial = real_fs_lock();
        let base = projectdocs_testutil::TempDir::new("shell/filetree", "one-layer");
        base.write("a.txt", b"x");
        base.subdir("sub");
        base.write("sub/deep.txt", b"x");

        let mut t = Tree::new(base.path().to_path_buf());
        let before = fs_reads();
        t.open(&RealFs);
        let delta = fs_reads() - before;
        assert_eq!(delta, 1, "展开根必须正好读一层（实测 {delta} 次）");
        assert!(t.root_node().error.is_none(), "读真目录不该失败");
        let rows = t.rows(50);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"a.txt"), "{names:?}");
        assert!(names.contains(&"sub"), "{names:?}");
        assert!(
            !names.contains(&"deep.txt"),
            "孙文件不在这一层里 —— 那会是「递归了」的直接证据：{names:?}"
        );
    }

    // ══════════════════════════════════════════════════════════════════
    // **切片 E1**：多个顶层根（每根独立展开 / 独立错误 / 独立读一层）
    // ══════════════════════════════════════════════════════════════════

    /// 一棵「两个根」的树（`a` / `b`，显示名 = 路径）。
    fn forest() -> Tree {
        Tree::with_roots(vec![
            (PathBuf::from("a"), "a".into()),
            (PathBuf::from("b"), "b".into()),
        ])
    }

    fn two_root_fs() -> FakeFs {
        FakeFs::default()
            .with("a", &[("sub", true), ("a.txt", false)])
            .with("a/sub", &[("inner.txt", false)])
            .with("b", &[("b.txt", false)])
    }

    #[test]
    fn two_roots_are_independent_rows_and_expansions() {
        // 红法（旧单根 `Tree`）：第二个根根本不存在 —— `with_roots` 与 `root_count`
        // 都编译不过；这一条同时钉住行序、节点号与「只展开其中一个根」。
        //
        // 这里断言的是 `fs_reads()` 的**恰好 0**，所以即使全用 `FakeFs` 也要拿
        // `real_fs_lock`（并行测试的真实读会让增量变成 1 —— 模块文档记过这个坑）。
        let _serial = real_fs_lock();
        let fs = two_root_fs();
        let mut t = forest();
        assert_eq!(t.root_count(), 2);
        t.open(&fs);
        assert!(t.is_expanded(0) && t.is_expanded(1), "open 之后两个根都展开着");
        let rows = t.rows(50);
        let got: Vec<(&str, u32, Option<usize>)> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.depth, r.node))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a", 0, Some(0)),
                ("sub", 1, None),
                ("a.txt", 1, None),
                ("b", 0, Some(1)),
                ("b.txt", 1, None),
            ],
            "两个根各占一行；每个根的孩子紧随其后"
        );
        assert_eq!(t.path_of(0), Some(Path::new("a")));
        assert_eq!(t.path_of(1), Some(Path::new("b")));

        // 只展开 a 的子目录：节点号从 `roots.len()` 起（单根时仍是 1）。
        let sub = t.intern(PathBuf::from("a/sub"), "sub".into(), 1);
        assert_eq!(sub, 2, "多根时子目录节点号从根数之后开始");
        t.toggle(sub, &fs);
        let names: Vec<String> = t.rows(50).into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["a", "sub", "inner.txt", "a.txt", "b", "b.txt"]);
        assert_eq!(t.path_of(2), Some(Path::new("a/sub")));

        // 折叠 b 的根：a 的子树完全不受影响，且再展开零次 IO。
        let before = fs_reads();
        assert!(t.toggle_root_at(1, &fs));
        assert!(!t.is_expanded(1));
        assert_eq!(
            t.rows(50).into_iter().map(|r| r.name).collect::<Vec<_>>(),
            vec!["a", "sub", "inner.txt", "a.txt", "b"],
            "折叠 b 不能把 a 的孩子藏掉"
        );
        assert!(t.toggle_root_at(1, &fs));
        assert!(t.is_expanded(1));
        assert_eq!(fs_reads() - before, 0, "折叠与再展开根都不读目录（孩子还在）");
        assert!(!t.toggle_root_at(9, &fs), "越界的根号返回 false，不 panic");
    }

    #[test]
    fn opening_two_roots_reads_exactly_two_directories() {
        // 「每根独立读一层」：两个根 = 2 次 read_dir。读成 1 是漏了第二个根，
        // 读成 3 是递归（孙目录也被读了）。
        let _serial = real_fs_lock();
        let a = projectdocs_testutil::TempDir::new("shell/filetree", "forest-a");
        let b = projectdocs_testutil::TempDir::new("shell/filetree", "forest-b");
        a.write("a.txt", b"a");
        b.write("b.txt", b"b");
        let mut t = Tree::with_roots(vec![
            (a.path().to_path_buf(), "a".into()),
            (b.path().to_path_buf(), "b".into()),
        ]);
        let before = fs_reads();
        t.open(&RealFs);
        let delta = fs_reads() - before;
        assert_eq!(delta, 2, "两个根各读一层（实测 {delta} 次）");
        let names: Vec<String> = t.rows(50).into_iter().map(|r| r.name).collect();
        assert!(names.contains(&"a.txt".to_string()), "{names:?}");
        assert!(names.contains(&"b.txt".to_string()), "{names:?}");
    }

    #[test]
    fn adding_an_unopened_root_reads_no_directory() {
        // 会话恢复把上次的根装回来时不能读目录：根行可见、展开要等用户点。
        let _serial = real_fs_lock();
        let mut t = tree();
        let before = fs_reads();
        let index = t.add_root_unopened(PathBuf::from("b"), "b".into());
        assert_eq!(index, 1);
        assert_eq!(fs_reads() - before, 0, "加一个未展开的根不许读目录");
        let rows = t.rows(10);
        assert_eq!(rows.len(), 2, "两个根都有一行");
        assert!(rows.iter().all(|r| !r.expanded), "两个根都还没展开");
    }

    #[test]
    fn adding_a_root_reads_exactly_that_root() {
        let _serial = real_fs_lock();
        let a = projectdocs_testutil::TempDir::new("shell/filetree", "add-a");
        let b = projectdocs_testutil::TempDir::new("shell/filetree", "add-b");
        a.write("a.txt", b"a");
        b.write("b.txt", b"b");
        let mut t = Tree::new(a.path().to_path_buf());
        t.open(&RealFs);
        let before = fs_reads();
        let index = t.add_root(b.path().to_path_buf(), "b".into(), &RealFs);
        assert_eq!(index, 1);
        assert_eq!(fs_reads() - before, 1, "新增根只读它自己那一层");
        assert!(t.is_expanded(1));
        let names: Vec<String> = t.rows(50).into_iter().map(|r| r.name).collect();
        assert!(names.contains(&"b.txt".to_string()), "{names:?}");
    }

    #[test]
    fn reloading_one_root_leaves_the_other_root_and_its_error_state_alone() {
        // 「每根独立监听」：a 被删之后只有 a 那一行带「不可读」，b 的文件仍在。
        let fs = two_root_fs();
        let mut t = forest();
        t.open(&fs);
        let before = t.rows(50);
        assert_eq!(before.len(), 5);

        // 只重读 a，而这次读失败（模拟根被删 / 改名 / 没权限）。
        assert!(!t.reload_root(0, &FakeFs::failing()));
        let rows = t.rows(50);
        assert!(rows[0].error.is_some(), "a 的根行要带错误");
        assert!(rows[0].name.contains("不可读"), "{:?}", rows[0].name);
        let names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
        assert!(
            names.contains(&"b.txt".to_string()),
            "b 根不受 a 的读失败影响：{names:?}"
        );
        assert_eq!(t.row_count(), 3, "a（不可读）+ b + b.txt");

        // 恢复之后（根又出现了）错误消失、a 的孩子回来。
        assert!(t.reload_root(0, &fs));
        let names: Vec<String> = t.rows(50).into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["a", "sub", "a.txt", "b", "b.txt"]);
        assert!(t.rows(50)[0].error.is_none());
    }

    #[test]
    fn rows_stop_at_the_limit_across_roots() {
        // `max` 是**全局**上限：只要一屏的行，就一个根一行（不线性化后面的根）。
        let t = forest();
        let rows = t.rows(1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "a");
        assert_eq!(t.rows(2).len(), 2);
        assert_eq!(t.rows(0).len(), 0);
    }

    #[test]
    fn a_collapsed_directory_keeps_its_children_so_re_expanding_is_free() {
        // 「折叠再展开」是最高频的操作；它必须零次 IO，且孩子顺序不变。
        let fs = FakeFs::default()
            .with("root", &[("src", true)])
            .with("root/src", &[("main.rs", false), ("lib.rs", false)]);
        let mut t = tree();
        t.open(&fs);
        let src = t.intern(PathBuf::from("root/src"), "src".into(), 1);
        t.toggle(src, &fs);
        let expanded = t.rows(50).len();
        assert_eq!(expanded, 4);

        let before = fs_reads();
        t.toggle(src, &fs); // 折叠
        assert_eq!(t.rows(50).len(), 2, "折叠之后少了 src 的两个孩子");
        let between = t.rows(50).len();
        t.toggle(src, &fs); // 再展开
        assert_eq!(t.rows(50).len(), expanded, "再展开恢复同样的行数");
        assert_ne!(between, expanded);
        assert_eq!(
            fs_reads() - before,
            0,
            "折叠与再展开都不该读目录（孩子还在）"
        );

        // 顺序也必须一样（`sort_entries` 的确定性在这一层被看见）。
        let order: Vec<String> = t.rows(50).iter().map(|r| r.name.clone()).collect();
        assert_eq!(order, vec!["root", "src", "lib.rs", "main.rs"]);
    }

    #[test]
    fn a_failed_child_read_is_remembered_so_it_does_not_retry_every_frame() {
        // 子目录读失败后，`toggle` 的第二次调用走「`error.is_some()`」那条
        // 零 IO 分支 —— 否则一个没权限的目录会在用户每次点它时再敲一次磁盘。
        let fs = FakeFs::default().with("root", &[("locked", true)]);
        let mut t = tree();
        t.open(&fs);
        let locked = t.intern(PathBuf::from("root/locked"), "locked".into(), 1);
        let mut failing = FakeFs::failing();
        t.toggle(locked, &failing);
        assert!(t.is_expanded(locked), "读失败也算「展开过了」");
        let rows = t.rows(10);
        let row = rows.iter().find(|r| r.name == "locked").expect("locked 那行");
        assert!(row.error.is_some(), "读失败要显示出来（铁律 3：降级可见）");
        // 再点一次：折叠（零 IO），再点：展开（孩子空但 error 在 → 零 IO）。
        assert!(t.toggle(locked, &failing));
        assert!(!t.is_expanded(locked));
        assert!(t.toggle(locked, &failing));
        assert!(t.is_expanded(locked));
        // 顺便把「失败的文件系统」用掉，免得编译器说它没被读。
        failing.fail = true;
    }

    #[test]
    fn reload_preserves_expansion_and_relinks_changed_entries() {
        let (mut tree, _) = opened_tree();
        let fs = FakeFs::default()
            .with("root", &[("src", true), ("new.md", false)])
            .with("root/src", &[("new.rs", false)]);
        tree.reload(&fs);
        let rows = tree.rows(50);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["root", "src", "new.rs", "new.md"]);
        assert!(tree.is_expanded(1));
        assert_eq!(rows[1].node, Some(1));
        assert!(rows.iter().all(|row| row.error.is_none()));
    }

    #[test]
    fn reload_keeps_deleted_directories_out_of_visible_rows() {
        let (mut tree, _) = opened_tree();
        let fs = FakeFs::default().with("root", &[("a.txt", false)]);
        tree.reload(&fs);
        let rows = tree.rows(usize::MAX);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].name, "a.txt");
        assert!(tree.row(2).is_none());
        assert_eq!(tree.row_count(), 2);
    }

    // ══════════════════════════════════════════════════════════════════
    // 排序：三条规则各自一条断言
    // ══════════════════════════════════════════════════════════════════

    fn entries(raw: &[(&str, bool)]) -> Vec<Entry> {
        raw.iter()
            .map(|(n, d)| Entry::plain((*n).to_string(), *d, PathBuf::from(*n)))
            .collect()
    }

    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn directories_come_first_then_names_case_insensitively() {
        // ① 目录在前 ② 名字不区分大小写。
        // 若有人把排序改回「纯字节序」，`Cargo.toml` / `README.md` 会跑到 `crates`
        // 与 `benches` 前面 —— 这一条会红。
        let mut v = entries(&[
            ("zeta.txt", false),
            ("Cargo.toml", false),
            ("src", true),
            ("README.md", false),
            ("assets", true),
            ("alpha.rs", false),
        ]);
        sort_entries(&mut v);
        assert_eq!(
            names(&v),
            vec!["assets", "src", "alpha.rs", "Cargo.toml", "README.md", "zeta.txt"],
            "目录在前、其余按名字不区分大小写"
        );
    }

    #[test]
    fn equal_names_in_different_case_have_a_deterministic_order() {
        // ③ 不区分大小写相等时按原名逐字节 —— 否则两次排序可能给出两个顺序，
        // 而排序结果会被缓存进 `Node::children`，用户折叠再展开就会看到「换了位置」。
        let mut v = entries(&[("b", false), ("A", false), ("a", false), ("B", false)]);
        sort_entries(&mut v);
        assert_eq!(names(&v), vec!["A", "a", "B", "b"]);
        let once: Vec<String> = names(&v).iter().map(|s| s.to_string()).collect();
        sort_entries(&mut v);
        let twice: Vec<String> = names(&v).iter().map(|s| s.to_string()).collect();
        assert_eq!(once, twice, "再排一次必须完全一样");
    }

    #[test]
    fn sorting_does_not_touch_paths() {
        // 排序只换位置、不改内容。若有人顺手 `canonicalize` 了路径（一次 IO/项），
        // 这一条会红 —— 而那种 IO 会让「展开一个 2 万文件的目录」多 2 万次磁盘访问。
        let mut v = entries(&[("a", false), ("b", true)]);
        sort_entries(&mut v);
        for e in &v {
            assert_eq!(e.path, PathBuf::from(&e.name), "路径必须仍是父目录 + 名字");
            assert!(!e.path.is_absolute(), "不该被规范化成绝对路径");
            assert_eq!(e.node, None, "排序不动节点号");
        }
    }

    // ══════════════════════════════════════════════════════════════════
    // 可见行：DFS 顺序、缩进层级、截断
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn visible_rows_are_depth_first_with_the_root_first() {
        let (t, _fs) = opened_tree();
        let rows = t.rows(50);
        let got: Vec<(&str, u32)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(
            got,
            vec![
                ("root", 0),
                ("src", 1),
                ("lib.rs", 2),
                ("main.rs", 2),
                ("a.txt", 1),
                ("zeta.md", 1),
            ],
            "根在第一行；目录的孩子紧跟在它后面（DFS 前序）；文件在目录之后"
        );
    }

    #[test]
    fn rows_stop_at_the_limit_so_a_huge_directory_costs_one_screen() {
        // 「画一屏」的成本必须只与屏幕高度有关：`max` 到了就停。
        // 若有人把 `max` 忽略掉，一个 2 万文件的目录会每帧线性化 2 万行。
        let fs = FakeFs::default().with_files("root", 20_000);
        let mut t = tree();
        t.open(&fs);
        assert_eq!(t.row_count(), 20_001, "全部可见行是 2 万 + 根");
        assert_eq!(t.rows(1).len(), 1, "只要一行就只给根");
        assert_eq!(t.rows(37).len(), 37, "一屏 37 行就只线性化 37 行");
        assert_eq!(t.rows(0).len(), 0);
    }

    #[test]
    fn a_directory_that_is_not_expanded_has_no_children_rows() {
        let fs = FakeFs::default()
            .with("root", &[("src", true), ("docs", true)])
            .with("root/src", &[]);
        let mut t = tree();
        t.open(&fs);
        // 只是「展开根」：两个子目录都在，但都没有孩子行。
        let rows = t.rows(50);
        assert_eq!(rows.len(), 3);
        assert!(rows[1..].iter().all(|r| !r.expanded), "子目录都还没展开");
        assert_eq!(rows[1].node, None, "还没登记 → 没有节点号");
        // 登记并展开 src（它在 `fs` 里被显式记成空层）。
        let src = t.intern(PathBuf::from("root/src"), "src".into(), 1);
        t.toggle(src, &fs);
        let rows = t.rows(50);
        assert_eq!(
            rows.iter().map(|r| (r.name.as_str(), r.expanded, r.node)).collect::<Vec<_>>(),
            vec![("root", true, Some(0)), ("docs", false, None), ("src", true, Some(1))],
            "展开 src 之后它的箭头要变 ▾，且缩进/排序都不变"
        );
    }

    #[test]
    fn a_failed_read_shows_up_on_the_root_row_instead_of_vanishing() {
        // 打不开的根必须**可见**（SPEC §4.1 铁律 3「降级可见」）。
        let mut t = tree();
        t.open(&FakeFs::failing());
        let rows = t.rows(10);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].error.is_some(), "读失败之后根那一行要带原因");
        // **切片 E1**：只有红色名字不够 —— 行文字必须说清「不可读」，
        // 否则用户分不清「空目录」与「根被删了」。
        assert!(
            rows[0].name.contains("不可读"),
            "根读失败时行内要写「不可读」：{:?}",
            rows[0].name
        );
        assert!(t.is_open(), "读失败不等于「没展开」—— 用户按过一次了");
        assert_eq!(t.expanded_count(), 1);
    }

    #[test]
    fn intern_is_idempotent_so_double_clicking_never_duplicates_a_node() {
        // 「折叠 → 展开 → 又点一次箭头」不能让 `nodes` 里长出重复节点，
        // 否则屏幕上行序会重复（同一层出现两次）。
        let mut t = tree();
        let a = t.intern(PathBuf::from("root/src"), "src".into(), 1);
        let b = t.intern(PathBuf::from("root/src"), "src".into(), 1);
        assert_eq!(a, b);
        assert_eq!(t.expanded_count(), 0, "登记不等于展开");
    }

    #[test]
    fn node_zero_is_the_root_and_directories_start_at_one() {
        // 节点号的约定（`path_of` / `is_expanded` / `toggle` 都依赖它）。
        let (t, _fs) = opened_tree();
        assert_eq!(t.path_of(0), Some(Path::new("root")));
        assert_eq!(t.path_of(1), Some(Path::new("root/src")));
        assert_eq!(t.path_of(999), None, "越界返回 None（不 panic）");
        assert!(t.is_expanded(0), "根展开了");
        assert!(t.is_expanded(1), "src 展开了");
        assert!(!t.is_expanded(2), "越界按「没展开」处理");
    }

    #[test]
    fn toggling_the_root_node_number_is_a_no_op() {
        // 节点 0 是根，它由 `open` / `close` 负责 —— `toggle(0)` 必须什么都不做
        // （而不是悄悄折叠一个别人不知道的节点）。
        let (mut t, fs) = opened_tree();
        let before = t.rows(50).len();
        assert!(!t.toggle(0, &fs));
        assert_eq!(t.rows(50).len(), before);
        // `close()` 才是折叠根的正路。
        t.close();
        assert!(!t.is_open());
        assert_eq!(t.rows(50).len(), 1);
        assert_eq!(t.expanded_count(), 1, "src 还展开着（只是看不见了）");
    }

    #[test]
    fn root_toggle_reuses_cached_children() {
        let (mut tree, fs) = opened_tree();
        assert!(tree.is_open());
        tree.toggle_root(&fs);
        assert!(!tree.is_open());
        assert_eq!(tree.rows(10).len(), 1);
        tree.toggle_root(&fs);
        assert!(tree.is_open());
        assert_eq!(tree.rows(10).len(), 6);
        assert!(tree.is_expanded(1), "根再展开不得丢掉子目录的展开状态");
    }

    #[test]
    fn a_deep_tree_does_not_blow_the_stack() {
        // 显式栈的意义：500 层深目录在递归里会爆栈，而爆栈的进程退出没有提示。
        // 造 500 层，逐层登记 + 展开，确认不崩且行数是 501。
        let mut fs = FakeFs::default();
        let mut p = PathBuf::from("root");
        fs = fs.with("root", &[("d0", true)]);
        for i in 0..500 {
            let child = format!("d{i}");
            let next = p.join(&child);
            let name = if i == 499 {
                "leaf.rs".to_string()
            } else {
                format!("d{}", i + 1)
            };
            let is_dir = i != 499;
            fs = fs.with(&next.display().to_string(), &[(&name, is_dir)]);
            p = next;
        }
        let mut t = tree();
        t.open(&fs);
        let mut path = PathBuf::from("root");
        for i in 0..500 {
            path = path.join(format!("d{i}"));
            let id = t.intern(path.clone(), format!("d{i}"), (i + 1) as u32);
            assert!(t.toggle(id, &fs), "展开第 {i} 层");
        }
        assert_eq!(t.row_count(), 502, "根 + 500 层 + 一个叶子");
    }

    // ══════════════════════════════════════════════════════════════════
    // 布局与命中
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn layout_allocates_one_rect_per_visible_row_and_stops_at_the_bottom() {
        let rows = six_rows();
        // 面板高 = 客户区 200 - 状态栏 34 = 166；标题条 26；行高 20
        // → (166-26)/20 = 7 行放得下，而实际只有 6 行要画。
        let l = layout(&rows, 200, 34, 26, 240, 0, 20);
        let panel = l.panel.expect("面板必须存在");
        assert_eq!(panel.bottom, 200 - 34, "面板不进状态栏那一条");
        assert_eq!(panel.right, 240);
        assert_eq!(l.rows.len(), 6, "只有 6 行要画（放得下 7 行，但树只有 6 行）");
        assert_eq!(l.rows[0].top, 26, "第一行在标题条之下");
        assert_eq!(l.rows[0].bottom - l.rows[0].top, 20);
        for pair in l.rows.windows(2) {
            assert_eq!(pair[0].bottom, pair[1].top, "行与行必须严丝合缝");
        }
        assert!(l.rows[5].bottom <= panel.bottom, "最后一行不出面板");
    }

    #[test]
    fn layout_only_gives_rects_to_the_rows_that_fit() {
        // 一个 2 万行的树：布局**只能**分配得下那几行的矩形（每帧都算）。
        // 若有人把 `capacity` 改成 `rows.len()`，这条会红 —— 而那意味着每帧
        // 分配 2 万个矩形。
        let fs = FakeFs::default().with_files("root", 20_000);
        let mut t = tree();
        t.open(&fs);
        let rows = t.rows(usize::MAX);
        assert_eq!(rows.len(), 20_001);
        let l = layout(&rows, 800, 34, 26, 240, 0, 20);
        // (800-34-26)/20 = 37 行。
        assert_eq!(l.rows.len(), 37, "只给放得下的行分配矩形");
    }

    #[test]
    fn a_closed_sidebar_has_no_panel_and_no_rows() {
        // `Ctrl+B` 关掉之后：布局为空 ⇒ 命中恒 `None` ⇒ 正文点击语义与本批次之前
        // 逐字节相同。这一条是「关掉时不能影响正文绘制」的可执行形式。
        let l = layout(&six_rows(), 200, 34, 26, 0, 0, 20);
        assert!(!l.is_visible());
        assert!(l.rows.is_empty());
        assert_eq!(l.right_edge(), 0, "关掉时正文从 x=0 开始");
        assert_eq!(hit_test(&l, 5, 5), TreeHit::None);
    }

    #[test]
    fn clicking_a_row_hits_that_row() {
        let rows = six_rows();
        let l = layout(&rows, 200, 34, 26, 240, 0, 20);
        for (i, r) in l.rows.iter().enumerate() {
            let mid_y = (r.top + r.bottom) / 2;
            assert_eq!(hit_test(&l, 100, mid_y), TreeHit::Row(i));
            assert_eq!(hit_test(&l, r.left, r.top), TreeHit::Row(i), "左上角");
        }
    }

    #[test]
    fn clicking_the_header_or_below_the_last_row_is_not_the_body() {
        // **F1-2**：顶栏那一条（`y < 26`）现在有三个可判定的区域，但**都不是行** ——
        // 点击不许漏进正文。`x < right - 2*按钮宽` 是标题，往右依次是 `⟳` 与 `⊟`。
        let rows = six_rows();
        let l = layout(&rows, 200, 34, 26, 240, 0, 20);
        assert_eq!(
            hit_test(&l, 100, 0),
            TreeHit::Header(HeaderHit::Title),
            "标题条左半边是标题（吞掉）"
        );
        assert_eq!(hit_test(&l, 100, 25), TreeHit::Header(HeaderHit::Title));
        // 两个方块按钮各占「顶栏高」那么宽：26 → [188,214) 是刷新、[214,240) 是折叠。
        assert_eq!(
            hit_test(&l, 200, 10),
            TreeHit::Header(HeaderHit::Refresh),
            "右数第二个方块是刷新"
        );
        assert_eq!(
            hit_test(&l, 230, 10),
            TreeHit::Header(HeaderHit::CollapseAll),
            "最右的方块是全部折叠"
        );
        assert_eq!(
            hit_test(&l, 187, 10),
            TreeHit::Header(HeaderHit::Title),
            "刷新左边一格仍然是标题（按钮是右对齐的方块，不是整条）"
        );
        // 6 行画到 y=146 为止，146..166 是面板底部的空白。
        assert_eq!(hit_test(&l, 100, 150), TreeHit::Gap, "行用完之后的空白仍归面板");
        assert_eq!(hit_test(&l, 100, 165), TreeHit::Gap);
        assert_eq!(hit_test(&l, 100, 199), TreeHit::None, "状态栏不是面板的一部分");
    }

    #[test]
    fn a_panel_without_a_header_has_no_header_hit_area() {
        // `header_height == 0`（classic 那条路径可以这么要求）：整块面板都是行 / 空白，
        // 「顶栏」在命中上不存在 —— 于是不会出现「点到一条看不见的按钮」。
        let rows = six_rows();
        let l = layout(&rows, 200, 34, 0, 240, 0, 20);
        assert!(l.header.is_none());
        assert_eq!(l.header_button_width(), 0);
        assert_eq!(hit_test(&l, 100, 5), TreeHit::Row(0), "没有顶栏时第一行从 y=0 起");
    }

    #[test]
    fn clicking_right_of_the_panel_falls_through_to_the_body() {
        // 侧边栏右侧是正文 —— 点它必须穿透。这是「侧边栏不吃正文点击」。
        let rows = six_rows();
        let l = layout(&rows, 200, 34, 26, 240, 0, 20);
        assert_eq!(hit_test(&l, 240, 60), TreeHit::None, "右缘是开区间");
        assert_eq!(hit_test(&l, 400, 60), TreeHit::None);
    }

    #[test]
    fn scrolling_the_panel_reports_indices_in_the_full_row_space() {
        // `first_row` 的偏移必须体现在命中结果里，否则滚下去之后点第一行会展开
        // 第 1 个目录（而不是屏幕上那一个）。
        let rows = six_rows();
        let l = layout(&rows, 200, 34, 26, 240, 2, 20);
        assert_eq!(l.first_row, 2);
        assert_eq!(hit_test(&l, 100, 30), TreeHit::Row(2), "屏幕上第一行是 rows[2]");
        assert_eq!(hit_test(&l, 100, 50), TreeHit::Row(3));
    }

    #[test]
    fn layout_scales_with_dpi() {
        let rows = six_rows();
        let base = layout(&rows, 600, 34, 26, 240, 0, 20);
        let scaled = layout(&rows, 1200, 68, 52, 480, 0, 40);
        assert_eq!(scaled.rows.len(), base.rows.len(), "200% 下行数与 100% 相同");
        assert_eq!(scaled.rows[0].bottom - scaled.rows[0].top, 40);
        assert_eq!(scaled.panel.unwrap().right, 480);
    }

    #[test]
    fn the_setting_is_clamped_and_the_window_still_wins() {
        // 纯函数：不改进程级设置值，于是与并行测试互不影响。
        assert_eq!(super::panel_width_for(320, 1920, 1.0), 320);
        assert_eq!(super::panel_width_for(100, 1920, 1.0), 120, "下界");
        assert_eq!(super::panel_width_for(800, 1920, 1.0), 640, "窄窗上限仍是 640");
        assert_eq!(super::panel_width_for(600, 1920, 1.0), 600);
        assert_eq!(super::panel_width_for(600, 400, 1.0), 200, "窄窗口仍不超过一半");
        assert_eq!(super::panel_width_for(240, 0, 1.0), 0);
        assert_eq!(super::panel_width_for(320, 1920, 2.0), 640, "200% 下翻倍");
        assert_eq!(super::panel_width_setting(), super::PANEL_WIDTH, "缺省仍是 240");
    }

    #[test]
    fn panel_width_never_eats_the_editor_on_a_narrow_window() {
        // 宽窗口用默认宽度；窄到一半小于默认值时夹到一半；极窄时退化成一半。
        assert_eq!(panel_width(1920, 1.0), PANEL_WIDTH, "宽窗口用默认宽度");
        assert_eq!(panel_width(800, 1.0), 240, "800/2 = 400 > 240，仍是默认");
        assert_eq!(panel_width(400, 1.0), 200, "400/2 = 200 < 240 → 夹到 200");
        assert_eq!(panel_width(200, 1.0), 100, "极窄窗口退化成一半");
        assert_eq!(panel_width(0, 1.0), 0);
        assert_eq!(panel_width(1920, 2.0), 480, "200% 下默认宽度翻倍");
    }

    #[test]
    fn indentation_is_depth_times_one_step() {
        assert_eq!(row_indent(0, 1.0), 0);
        assert_eq!(row_indent(1, 1.0), INDENT_STEP);
        assert_eq!(row_indent(3, 1.0), INDENT_STEP * 3);
        assert_eq!(row_indent(1, 2.0), INDENT_STEP * 2);
    }

    // ══════════════════════════════════════════════════════════════════
    // 生产 IO 实现的形状（读一个**真的**目录）
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn real_fs_reads_one_layer_and_reports_directories() {
        // 用本仓库自己的 `.pdc-tmp/`（测试纪律：绝不碰 `benchdata/`）。
        let _serial = real_fs_lock();
        let base = projectdocs_testutil::TempDir::new("shell/filetree", "real-fs");
        base.write("a.txt", b"x");
        base.write("sub/deep.txt", b"x");

        let got = RealFs.read_dir(base.path()).expect("读目录");
        let mut names: Vec<(&str, bool)> = got.iter().map(|(n, d)| (n.as_str(), *d)).collect();
        names.sort();
        assert_eq!(
            names,
            vec![("a.txt", false), ("sub", true)],
            "只读一层：`sub/deep.txt` 不在这一层里"
        );
    }

    /// **验收**：展开一个 1000 项的目录必须 < 50 ms（PLAN §4 的 2.1 那条标准）。
    ///
    /// # 它怎么才会红
    ///
    /// ① 有人在 `read_layer` / `sort_entries` 里加了逐项 IO（`canonicalize`、
    ///    `metadata()`、`is_dir()` 再读一次）—— 1000 项 × 一次 stat 就是几毫秒到几十毫秒；
    /// ② 有人把排序换成了 `O(n²)` 的写法，或者每项都 `to_lowercase()` 两次
    ///    （那是 1000 次堆分配，虽然仍在预算内，但 2 万项时会爆）；
    /// ③ 有人改成递归读（读 1000 项变成读 20 万项）。
    ///
    /// 阈值取 **50 ms**（PLAN 原文），并且**不**用平均值的置信区间 ——
    /// 取 5 次里的最慢一次，那才是用户能感觉到的那一次（与 `startup` 基准的
    /// `t1_us_min` 相反：那边取最小是因为要的是「同一台机器上能不能做到」，
    /// 这边取最大是因为要的是「会不会卡住」）。
    #[test]
    fn expanding_a_thousand_file_directory_is_under_50ms() {
        let _serial = real_fs_lock();
        let base = projectdocs_testutil::TempDir::new("shell/filetree", "expand-1k");
        for i in 0..1000 {
            base.write(&format!("file{i:04}.txt"), b"");
        }
        // 预热一次（首个 `read_dir` 会触发 NTFS 的目录元数据读取与页缓存填充）
        let _ = time_expand(base.path(), &RealFs);
        let mut worst = std::time::Duration::ZERO;
        let mut n = 0;
        for _ in 0..5 {
            let (count, took) = time_expand(base.path(), &RealFs);
            n = count;
            worst = worst.max(took);
        }
        assert_eq!(n, 1000, "必须真的读到 1000 项");
        assert!(
            worst < std::time::Duration::from_millis(50),
            "展开 1000 项的目录耗时 {:?}，超过 50 ms 的验收线",
            worst
        );
    }

    #[test]
    fn a_missing_directory_is_an_error_not_a_panic() {
        // 与其它碰 `RealFs` 的测试串行（`RealFs` 失败前也会给 `FS_READS` 加一）。
        let _serial = real_fs_lock();
        let got = RealFs.read_dir(Path::new("Z:\\definitely-not-here-pdc-2-1"));
        assert!(got.is_err(), "不存在的目录必须返回 Err");
    }
}

#[cfg(test)]
mod filter_tests;
#[cfg(test)]
mod sort_tests;
#[cfg(test)]
mod gitignore_tests;
#[cfg(test)]
mod reveal_tests;
#[cfg(test)]
mod hidden_tests;
