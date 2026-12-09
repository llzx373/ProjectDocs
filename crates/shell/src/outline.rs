//! **批次 4.1（PLAN §6 / 4.1）**：Markdown 大纲的**纯逻辑** —— 标题解析、层级树、侧栏几何、命中。
//!
//! # 一句话
//!
//! 从 Markdown 的**字节**里认出「哪些行是标题、几级、文字是什么、在第几行」，再把它们
//! 排成侧边栏那一列行；点击一行 → 给出「跳到第几行」。**不碰渲染**（那是 4.3）。
//!
//! # 与 `filetree` / `results` 同一个形状
//!
//! 本模块**不认识** `HWND` / `HDC` / `Document` / `Key`。它的输入只有一种 —— 一段
//! `&[u8]`（[`parse`]）；输出只有两种 —— [`Node`]（标题）与几个矩形（[`layout`]）。
//! 于是这四件最容易错的事都能在 `cargo test` 里钉住，而不需要开窗口去点：
//!
//! | 容易错的事 | 在这里被谁钉住 |
//! |---|---|
//! | 启动时偷偷读了文件内容 | [`read_file`] 是**唯一**的读取出口，`OUTLINE_READS` 计数；`main` 里有一条增量必须为 0 的断言 |
//! | 围栏里的 `#` 被当成标题（与 `highlight` 分叉）| [`split_lines`] 的围栏判据 + `the_fence_rule_agrees_with_the_highlight_crate` 对拍 |
//! | 层级跳跃 / 多个 h1 排出一棵歪树 | [`build_tree`] 的「父 = 最近一个比我浅的」+ 三条测试 |
//! | 几千个标题每帧全部布局 | [`layout`] 只给放得下的行分配矩形（与 `filetree::layout` 同一条纪律）|
//!
//! ```text
//!   app::open_outline / refresh_outline / paint
//!         │  给出：一个路径、客户区尺寸、缩放、鼠标坐标
//!         ▼
//!   ┌──────────────────────────────────────────┐   纯逻辑（本模块）
//!   │ parse(bytes)   → Vec<Node>               │ → 标题（层级 / 行号 / 文字）
//!   │ build_tree     → 父子下标                │ → 树
//!   │ rows(first,max)→ Vec<OutlineRow>         │ → 一屏放得下的行
//!   │ layout(...)    → OutlineLayout           │ → 几个矩形
//!   │ hit_test(...)  → OutlineHit              │ → Row(i) | Gap | None
//!   └──────────────────────────────────────────┘
//!                   │
//!                   ▼
//!         std::fs::File + read（**唯一**的 IO 出口，且只在用户按 Ctrl+Shift+O 之后）
//! ```
//!
//! # 标题判据：**与 `highlight` 的 Markdown 定义逐字对齐**
//!
//! 这是本批次最容易分叉的地方 —— 若高亮认为是标题而大纲不认（或反过来），用户会
//! 看到「左边写着标题、正文里它不是标题」。所以判据不是在这里重新设计的，而是抄的
//! [`projectdocs_highlight::scan`] 的两条：
//!
//! | 结构 | `scan::scan_markup_prefix` / `scan::markdown_fence` 的原文 | 本模块的 [`heading_level`] / [`is_fence`] |
//! |---|---|---|
//! | 标题 | `#` 到 `######` 之后**必须**是一个空格（`#tag` 不是标题）| 同 |
//! | 前导空格 | **最多 3 个**（CommonMark 的容差）| 同 |
//! | 围栏 | 行首 ≤3 空格之后 **3 连以上**的 `` ` `` 或 `~`，整行都是它（可带语言名）| 同 |
//! | 围栏内 | **不响应任何标记**（`scan` 的 `CTX_MARKDOWN` 编号 1 那条）| 整行跳过 |
//!
//! 「对齐」不是一句承诺：`the_fence_rule_agrees_with_the_highlight_crate` 拿一份
//! 语料（含 `    # 四空格`、```` ``` ```` 与 `~~~` 里的标题、未闭合围栏）**同时**
//! 问本模块与 `highlight::Engine`，断言「大纲认为是标题的行」与「高亮把那一行涂成
//! `Style::Markup` 的行」是**同一个集合**。谁把判据改歪了，那一条就红。
//!
//! # `~~~` 围栏：曾经是一条分叉，现在是**一致**
//!
//! 批次 4.1 交付时 `highlight` 只认 `` ``` ``（`markdown_fence` 拿
//! `End::close` 的首字符去数连写），于是 `~~~` 里的 `# x` 正文说是标题、大纲说
//! 不是。那是**高亮层的缺陷**，当时用一条 `tilde_fences_are_a_known_highlight_
//! divergence` 如实钉住。现在 `End` 能同时登记两种结束串（`End::either`），
//! 那条测试改成了 `tilde_fences_agree_with_the_highlight_crate` —— 断言两者**一致**。
//! 这一档不记「开的是哪种字符」（行状态只有 1 字节），所以 `` ``` `` 与 `~~~`
//! 之间仍可互相关闭；那条限制写在 `highlight::scan::scan_inside_context_from`
//! 的注释里，不在本模块的判据范围内。
//!
//! # Setext 标题（`===` / `---`）：**不认**，理由三条
//!
//! 1. **对齐**：`scan_markup_prefix` 不认它 —— 它把 `---` 当**分隔线**（整行 Markup）。
//!    认 Setext 就会造出「大纲说这是 h2、正文说这是一条横线」的分叉，而那正是上面
//!    那条对拍测试要挡的事。
//! 2. **歧义**：`---` 在 Markdown 里同时可以是分隔线、`- ` 列表的延续、YAML 的
//!    front-matter 定界符。要正确区分它们必须知道「上一行是不是段落」，而那是
//!    **块级解析**（4.3 的事）。
//! 3. **收益**：Setext 在现代 Markdown 里罕见到可以忽略（README 的标题基本都是 ATX）。
//!
//! 这条取舍写在 [`parse`] 的文档里，并由 `setext_underlines_are_not_headings` 钉住 ——
//! 那一条同时断言「`---` 不会被认成 h2」，于是「将来有人顺手加了 Setext」会红。
//!
//! # 标题文本：**剥掉行内标记**（`**粗**` → `粗`）
//!
//! 侧边栏只有一列窄格子（240 px），而 `**` / `` ` `` / `[ ]( )` 这些标记在**标题树**
//! 里是纯噪音：用户扫的是「有哪几节」，不是「那一节的源码长什么样」。
//!
//! 剥的范围（[`strip_inline`]）：
//!
//! | 丢掉的 | 例子 |
//! |---|---|
//! | 强调标记 | `**粗**` → `粗`、`*斜*` → `斜`、`~~删~~` → `删` |
//! | 行内代码的反引号（**内容保留**）| `` `fn parse()` `` → `fn parse()` |
//! | 链接 / 图片的语法，**保留显示文字** | `[文档](a.md)` → `文档`、`![图](a.png)` → `图` |
//! | 行尾的 ATX 闭合 `#` 串 | `## 标题 ##` → `标题` |
//!
//! **保留**原文里的 `\` 转义（`\*` → `\*`，不还原成 `*`）：还原它是「渲染」，而本批次
//! 只做大纲。空标题（`#` 后面只有空格）保留成一个**图形意义上的空行**（见
//! [`Node::text`]）：它是一节，只是没起名字。
//!
//! # 层级跳跃与多个 h1
//!
//! | 情形 | 处理 | 为什么 |
//! |---|---|---|
//! | `#` 直接到 `###`（跳级）| 父 = **最近一个比我浅的**（h1）；`depth` 是**实际的** 3 | 「跳过一级」是作者的排版选择，不是错误。插一层假节点会造出一个用户没写过的条目 |
//! | 多个 `#` | 每个都是**根**（`parent == None`、`depth == 1`）| Markdown 允许；合并它们会丢掉章节边界 |
//! | 第一个标题是 h3 | 它是根，`depth` 仍是 3 | 同上：不假装文件有一个 h1 |
//! | 文件里一个标题都没有 | [`Tree::is_empty`] 为真，侧栏显示一行占位 | 空侧栏会让人以为「面板坏了」 |
//!
//! # 上界（照 `#文本` 的「前 N 文件 × 前 N 字节 + 如实标截断」）
//!
//! | 上界 | 值 | 理由 |
//! |---|---|---|
//! | 读多少字节 | [`MAX_BYTES`] = 1 MiB | 与 `chain::MAX_BYTES_PER_FILE` 同一个数：一个 1 MiB 的 Markdown 有约 3 万个标题，再多的话大纲本身已经不是导航工具了 |
//! | 认多少个标题 | [`MAX_NODES`] = 2000 | 1 MiB 的正文里 2000 个标题意味着平均每 500 字节一个 —— 再多的标题树比正文还长 |
//! | 一行多长 | [`MAX_LINE`] = 4 KiB | 超长行（一行 100 MB 的「文本」）不该让解析器在一条线上走完整个文件 |
//!
//! 撞到任何一个上界，[`Tree::truncated`] 为真，侧栏标题行如实标 `（已截断）`。
//! **不静默截断** —— 与 2.3 的 `#文本` 同一条纪律（见 `chain::Scan::truncated`）。
//!
//! # 铁律 2 的落点：**启动路径一次都不读**
//!
//! 本模块把「读文件内容」收窄到一个函数（[`read_file`]），并在与 `File::open` **同一行**
//! 给进程级计数器 [`OUTLINE_READS`] 加一。于是「启动时不解析大纲」不是一句承诺：
//!
//! - `outline::tests::parsing_bytes_reads_nothing`：解析（含全部边界语料）的增量必须是 **0**
//!   —— 解析是纯函数，它拿到的字节由调用方给；
//! - `outline::tests::reading_a_file_counts_exactly_once`：一次 [`read_file`] 的增量是 **1**
//!   （不是 0 —— 那说明读取绕过了计数器；也不是 2 —— 那说明分块读了两次）；
//! - `main::tests::the_startup_path_never_reads_anything_for_the_outline`：启动路径
//!   （`open::open_owned` + 首屏 + 索引）的增量必须是 **0**，且**同时**断言打开真的发生了。
//!
//! [`OUTLINE_READS`] 是**第五个**独立计数器（前四个是 `filetree::FS_READS`「树读了几个
//! 目录」、`quickopen::FS_READS`「清单扫了几个目录」、`chain::FILE_READS`「链式查询读了
//! 几个文件」、`recent::RECENT_READS`「读了几次最近列表」）。分开的理由与它们相同：
//! 合成一个会让「按过 `Ctrl+B` 之后再断言大纲零读取」变成一句假话。
//!
//! # 与另外两个侧栏的关系：**同一条垂直通道，三选一**
//!
//! `x = 0` 起的那一列同时只装得下一样东西：文件树（`Ctrl+B`）、项目搜索结果
//! （`Ctrl+Shift+F`）、大纲（`Ctrl+Shift+O`）。这条关系的**唯一执行点**是
//! `app::show_sidebar` —— 三个开关键都先调它，于是「三选一」不可能有个别入口漏掉。
//! 绘制层不需要知道谁占着那一列：它只看到 `Frame::tree` / `Frame::results` /
//! `Frame::outline` 三个 `Option` 里**至多一个**有值，而 [`crate::filetree::TreeLayout::right_edge`]
//! 与 [`OutlineLayout::right_edge`] 各给自己的宽度。
//!
//! # 什么时候解析
//!
//! **打开大纲面板那一刻**（`Ctrl+Shift+O`），不是打开 Markdown 那一刻。理由：
//!
//! 1. 铁律 2：打开文件只建结构（`open::open_owned` 只读首屏 64 KiB），一次 1 MiB 的
//!    全文解析不该出现在双击打开文件的那条路径上；
//! 2. 用户可能整场会话都不看大纲 —— 为一个没打开的面板付 1 MiB 的读取是白付的。
//!
//! 代价是「按下 `Ctrl+Shift+O` 到看见标题」要等一次读 + 一次解析（实测 1 MiB 约
//! 6 ms，见提交正文）。之后 `F5` 式刷新不做 —— 本批次没有「文件在磁盘上变了」的检测，
//! 那是文件监视器的事（已记入遗留）。

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

// ══════════════════════════════════════════════════════════════════════
// 1. IO：唯一的出口（可替换，因而可测「零读取」）
// ══════════════════════════════════════════════════════════════════════

/// 进程内**真的**读了多少次文件内容（只统计本模块的 [`read_file`]）。
///
/// 见模块文档「铁律 2 的落点」。它是 `pub(crate)`：`app.rs` 的启动路径测试与
/// `--outline-probe` 的诊断都要读它。
pub(crate) static OUTLINE_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几次文件内容。
///
/// 单调递增。测试断言它**前后两次的差**，所以测试之间的先后顺序不影响结论
/// （与 `filetree::fs_reads` / `chain::file_reads` 同一条纪律）。
pub(crate) fn reads() -> u64 {
    OUTLINE_READS.load(Ordering::Relaxed)
}

/// 一次读取的结果：`(读到的字节, 是不是因为上界而截断)`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResult {
    /// 读到的那段字节（最多 [`MAX_BYTES`]，可能以半个字符结尾 —— 解析按字节切行，
    /// 不要求 UTF-8 完整）。
    pub bytes: Vec<u8>,
    /// 文件比 [`MAX_BYTES`] 大吗（`true` = 后面的内容没看）。
    pub truncated: bool,
}

/// 读一个文件的前 [`MAX_BYTES`] 字节。**本模块唯一的 IO 出口。**
///
/// # 计数与 IO 在同一行
///
/// [`OUTLINE_READS`] 的自增写在 `File::open` 之后、`read` 之前的那一行 —— 任何人想
/// 在别处读文件内容（比如「顺便预热一下大纲」）都必须绕开本函数，而
/// `the_startup_path_never_reads_anything_for_the_outline` 会红。
///
/// # 为什么按块读到一个上限、而不是先 `metadata().len()`
///
/// `metadata()` 是**第二次**系统调用，而且它在「文件正在被写」时给出的长度与后来
/// 读到的不一定一致。按块读到 [`MAX_BYTES`] 就停，既不 peek 也不猜。
pub fn read_file(path: &Path) -> std::io::Result<ReadResult> {
    let max = max_bytes();
    let mut file = std::fs::File::open(path)?;
    OUTLINE_READS.fetch_add(1, Ordering::Relaxed);
    let mut bytes = Vec::with_capacity(64 * 1024);
    // `take` 让「读到上界」与「读完了」在返回值上分得开：`read_to_end` 返回的
    // 长度恰好等于上界时，我们不知道文件是不是还有内容 —— 再读一个字节才知道。
    let mut limited = (&mut file).take(max as u64);
    limited.read_to_end(&mut bytes)?;
    let truncated = if bytes.len() < max {
        false
    } else {
        // 恰好读满：再多读一个字节判「是不是真的还有」。
        let mut probe = [0u8; 1];
        file.read(&mut probe).map(|n| n > 0).unwrap_or(false)
    };
    Ok(ReadResult { bytes, truncated })
}

// ══════════════════════════════════════════════════════════════════════
// 2. 上界
// ══════════════════════════════════════════════════════════════════════

/// 最多读多少字节（与 `chain::MAX_BYTES_PER_FILE` 同一个数）。
///
/// 1 MiB 的 Markdown 约 3 万个标题，而 [`MAX_NODES`] 在那之前就会截断 —— 这个数
/// 是「读」的上界，那个数是「认」的上界，两者分开报（与 2.3 的 `#文本` 同一条纪律：
/// 「读了 1 MiB」与「命中数封顶」是两件事）。
pub const MAX_BYTES: usize = 1 << 20;

/// **P4**：设置项 `outline.max_bytes`（MiB）的当前值。
static MAX_BYTES_SETTING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(MAX_BYTES);

/// 当前大纲解析上限（字节；1–64 MiB）。
pub fn max_bytes() -> usize {
    MAX_BYTES_SETTING
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(1 << 20, 64 << 20)
}

/// 装当前大纲解析上限（按 MiB 给，夹 1–64）。
pub fn set_max_bytes_mb(mb: usize) {
    MAX_BYTES_SETTING.store(mb.clamp(1, 64) * (1 << 20), std::sync::atomic::Ordering::Relaxed);
}

/// 最多认多少个标题。
///
/// 1 MiB 正文里 2000 个标题 = 平均每 500 字节一个。再多的标题树比正文还长，
/// 那时「大纲」已经不是导航工具了（用户会去用搜索）。
pub const MAX_NODES: usize = 2000;

/// 一行最多扫多少字节。
///
/// 超长行（本项目有单行 100 MB 的样本）不该让解析器在一条线上走完整个输入 ——
/// 那是「成本与文件大小成正比」的另一种写法。超出的部分不参与「是不是标题」的判定：
/// 4 KiB 之后的 `#` 绝不可能是标题，因为标题的标记全在行首。
pub const MAX_LINE: usize = 4 * 1024;

/// 标题文本最多保留多少字节（超出的部分丢掉，末尾留一个 `…`）。
///
/// 侧边栏一行 240 px、约 28 列，一个 200 字节的标题在画面上本来就会被
/// `DT_END_ELLIPSIS` 截掉。在这里截断的意义是**内存**：`Vec<String>` 每项一次分配，
/// 而 2000 个 4 KiB 的「标题」就是 8 MB。
pub const MAX_TEXT_BYTES: usize = 200;

// ══════════════════════════════════════════════════════════════════════
// 3. 解析：字节 → 标题
// ══════════════════════════════════════════════════════════════════════

/// 一个标题。
///
/// # 行号是 **1 基**，与 `ScrollRequest::ToLine` 差一个
///
/// 本模块按用户的口径记行号（`文件:行`、状态栏的「行 N」、`Ctrl+G` 的输入都是 1 基）。
/// 真正跳转时 [`crate::scroll::ScrollRequest::ToLine`] 要 0 基，换算**只有一处**：
/// `app::outline_jump` 里那一个 `saturating_sub(1)`（与 `chain::line_index` 同一个
/// 取舍：换算写在一处，就不会有第二次）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// 层级：1..=6（ATX 的 `#` 个数）。
    pub level: u8,
    /// 行号（**1 基**）。
    pub line: u64,
    /// 剥离行内标记之后的显示文字（可能为空 —— `# ` 后面什么都没有）。
    pub text: String,
    /// 父节点在 [`Tree::nodes`] 里的下标（`None` = 根，即「它上面没有比我浅的标题」）。
    pub parent: Option<usize>,
    /// 显示的缩进层级 = **实际**的 ATX 级数 − 1（跳级时它比「父的层级 + 1」大）。
    ///
    /// 为什么要存而不是画的时候算：`layout` 与绘制要的是同一列，而「层级 →
    /// 缩进」的换算只该有一处。
    pub depth: u32,
}

impl Node {
    /// 这一行画在侧边栏上的缩进层级。
    ///
    /// 与 [`Node::depth`] 相同 —— 留这个方法是为了让「缩进从哪来」在绘制层只有一个
    /// 入口（与 `filetree::row_indent` 同一个用途）。
    ///
    /// 生产路径读的是 [`Node::depth`] 本身（`Tree::rows` 把它搬进 [`OutlineRow`]），
    /// 所以这个访问器是给测试与将来「按节点画别的东西」那类调用点留的。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn indent(&self) -> u32 {
        self.depth
    }
}

/// 一行的切分结果（`parse` 与单测共用）。
struct Line<'a> {
    /// 行号（1 基）。
    line_no: u64,
    /// 这一行的字节（已去掉行尾的 `\r`）。
    bytes: &'a [u8],
}

/// 把字节切成行，**并且**标出哪些行落在代码围栏里。
///
/// # 为什么围栏判据在这里、而不在 `heading_level` 里
///
/// 因为「是不是标题」是**逐行**的判断，而「在不在围栏里」是**跨行**的状态。
/// 混进 `heading_level` 会让它多收一个参数，而那个参数正是最容易忘传的东西
/// （`scan.rs` 里那条 `CTX_MARKDOWN` 上下文就是为了同一件事）。切分处的状态机
/// 只有一处，于是「围栏里的 `#` 不算标题」不可能在某个调用点被漏掉。
///
/// # CRLF
///
/// Windows 上的 Markdown 大多是 CRLF。行尾的 `\r` **先剥掉**再判围栏 —— 否则
/// ```` ```\r ```` 的「整行都是反引号」判定会失败（它后面还有一个 `\r`），于是围栏
/// 永远关不掉，后面整份文档都被当成代码。这是本模块最容易错的一处，有测试
/// `crlf_fences_still_open_and_close` 钉住。
fn split_lines(bytes: &[u8]) -> Vec<Line<'_>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut line_no = 1u64;
    let mut in_fence = false;
    while start <= bytes.len() {
        // 找到这一行的结尾（`\n`），或到达输入末尾。
        let end = bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| start + i)
            .unwrap_or(bytes.len());
        let mut line = &bytes[start..end];
        // CRLF：`\r` 不属于这一行。
        if let Some(stripped) = line.strip_suffix(b"\r") {
            line = stripped;
        }
        // 围栏行本身**也要收进结果**（它不是标题，但它翻转状态）。
        if is_fence(line) {
            in_fence = !in_fence;
            out.push(Line {
                line_no,
                // 围栏行给一个空切片：`heading_level` 看它一定返回 `None`，
                // 而「这一行是围栏」这个事实已经在状态里了。
                bytes: &[],
            });
        } else if in_fence {
            // 围栏内：整行跳过（`scan` 的 `CTX_MARKDOWN` 编号 1：不响应任何标记）。
            out.push(Line {
                line_no,
                bytes: &[],
            });
        } else {
            // 超长行只扫前 [`MAX_LINE`] 字节 —— 见那个常量的文档。
            out.push(Line {
                line_no,
                bytes: &line[..line.len().min(MAX_LINE)],
            });
        }
        if end == bytes.len() {
            break;
        }
        start = end + 1;
        line_no += 1;
    }
    out
}

/// 前导空格的个数（**最多数到 4** —— 第 4 个空格的意义只是「超过容差」）。
fn leading_spaces(line: &[u8]) -> usize {
    line.iter().take_while(|b| **b == b' ').count()
}

/// 这一行是**代码围栏**吗（```` ``` ```` / `~~~`，3 连以上，可以有语言名）。
///
/// 判据抄自 `highlight::scan::markdown_fence`（见模块文档那张对齐表）：
/// 前导 ≤3 空格，然后从**当前位置**起 3 连以上同一个字符（`` ` `` 或 `~`），
/// 之后的**任何内容都允许**（```` ```rust ```` 是围栏）。
pub fn is_fence(line: &[u8]) -> bool {
    let lead = leading_spaces(line);
    if lead > 3 || lead >= line.len() {
        return false;
    }
    let fence = line[lead];
    if fence != b'`' && fence != b'~' {
        return false;
    }
    // 从这个位置起连着几个 fence 字符。
    let run = line[lead..].iter().take_while(|b| **b == fence).count();
    if run < 3 {
        return false;
    }
    // `` ` `` 的围栏要求「语言名里不再有反引号」—— `scan_markup_prefix` 对整行标
    // Markup，不判语言名；这里也不判（多判一条就是多一处可能与它分叉的规则）。
    true
}

/// 这一行是几级标题（`None` = 不是标题）。
///
/// 判据抄自 `highlight::scan::scan_markup_prefix` 的 `b'#'` 分支：
/// 前导 ≤3 空格，然后 1..=6 个 `#`，**并且紧跟一个空格**。
///
/// | 行 | 结论 | 为什么 |
/// |---|---|---|
/// | `# T` | h1 | |
/// | `###### T` | h6 | |
/// | `####### T` | 不是标题 | 7 个 `#` 不是 ATX 标题（`scan` 的循环在 6 个停下，第 7 个是 `#` 而不是空格 → 不认）|
/// | `#T` | 不是标题 | 没有空格 → `#tag` |
/// | `   ## T` | h2 | ≤3 前导空格 |
/// | `    # T` | 不是标题 | 4 个空格 = 代码块（`scan` 同样不认）|
/// | `#` （行尾） | 不是标题 | `scan` 要求 `j < limit && bytes[j] == b' '` —— 行尾没有空格 |
/// | `# ` （只有空格） | **是** h1 | 空格在，标题文本为空（见 [`Node::text`]）|
pub fn heading_level(line: &[u8]) -> Option<u8> {
    let lead = leading_spaces(line);
    if lead > 3 || lead >= line.len() {
        return None;
    }
    let mut j = lead;
    while j < line.len() && line[j] == b'#' && j - lead < 6 {
        j += 1;
    }
    let level = j - lead;
    if level == 0 {
        return None;
    }
    // **必须**紧跟一个空格（`#tag` 不是标题）；行尾（没有空格）也不算。
    if j < line.len() && line[j] == b' ' {
        Some(level as u8)
    } else {
        None
    }
}

/// 取出标题的**正文**（跳过 `#` 串与那一个空格，并去掉行尾的 ATX 闭合 `#` 串）。
///
/// 行尾闭合串的判据与 CommonMark 一致：**被空格隔开**的一串 `#` 且到行尾。
/// `# C#` 里的 `C#` 不是闭合串（它前面没有空格）。
fn heading_body(line: &[u8]) -> &[u8] {
    let lead = leading_spaces(line);
    let mut j = lead;
    while j < line.len() && line[j] == b'#' {
        j += 1;
    }
    // 跳过那一个空格。
    if j < line.len() && line[j] == b' ' {
        j += 1;
    }
    let mut body = &line[j.min(line.len())..];
    // 行尾闭合串：先剥尾随空格（它可能是 `## T ##  ` 那种）。
    let trimmed_len = body
        .iter()
        .rposition(|b| *b != b' ' && *b != b'\t')
        .map(|i| i + 1)
        .unwrap_or(0);
    body = &body[..trimmed_len];
    // 从尾部数 `#`，若它前面**有一个空格**，那些 `#` 是闭合串。
    let hashes = body.iter().rev().take_while(|b| **b == b'#').count();
    if hashes > 0 && hashes < body.len() && body[body.len() - hashes - 1] == b' ' {
        body = &body[..body.len() - hashes];
    }
    // 闭合串前面通常还有一个空格：去掉它（否则 `## T ##` 会得到 `T `）。
    while let Some((last, rest)) = body.split_last() {
        if *last == b' ' || *last == b'\t' {
            body = rest;
        } else {
            break;
        }
    }
    // 前导空格也去掉：`#   T` 的正文是 `T`。
    let begin = body.iter().take_while(|b| **b == b' ').count();
    &body[begin..]
}

/// 剥掉行内标记，返回**显示文字**（见模块文档「标题文本」那张表）。
///
/// 这个函数是**纯展示**的：它产出的东西只用于侧边栏那一行字，从不参与「哪一行是标题」
/// 的判断（那是 [`heading_level`] 的事）。所以它做得保守一点也不会影响正确性 ——
/// 剥错了顶多让一行字多几个星号，不会让大纲多一个或少一个节点。
pub fn strip_inline(raw: &str) -> String {
    // 先按行内代码切段：代码里的 `*` / `[` 不是标记。
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let Some(open) = rest.find('`') else {
            push_prose(&mut out, rest);
            break;
        };
        push_prose(&mut out, &rest[..open]);
        // 反引号串的长度（``` `` `` 也是合法的行内代码定界符）。
        let open_run = rest[open..].bytes().take_while(|b| *b == b'`').count();
        let after = &rest[open + open_run..];
        // 闭合串是**同样长度**的一串反引号。`after` 里找它时不能把「更长的串的前缀」
        // 当成闭合（所以找到之后还要确认后面没有紧跟反引号）。
        let close = find_tick_run(after, open_run);
        match close {
            Some(close) => {
                // 代码内容**原样保留**，只是不再有反引号。
                out.push_str(&after[..close]);
                rest = &after[close + open_run..];
            }
            None => {
                // 没有闭合：**从那个反引号起**剩下的全是正文（`# 这是 \` 反引号`）。
                //
                // ⚠️ 必须是 `rest[open..]` 而不是 `rest` —— 前面那截 `rest[..open]`
                // 已经交给 `push_prose` 输出过了，整段再交一次会把它写两遍
                // （`a \` b` 变成 `a a \` b`，`inline_markup_is_stripped_but_text_is_kept`
                // 抓到的就是这个）。
                push_prose(&mut out, &rest[open..]);
                break;
            }
        }
    }
    out
}

/// 在 `text` 里找**恰好 `len` 个**连续反引号的起点（行内代码的闭合串）。
///
/// # 为什么要「恰好」
///
/// `` `a`` `` 里那个 2 连反引号不是 1 连的闭合串 —— 若只找「第一个反引号」，
/// 「代码段」会被切成「`a` + 一个多余反引号」。CommonMark 的规则是
/// 「闭合串长度必须与开启串相同」，这里就是它。
fn find_tick_run(text: &str, len: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        if i - start == len {
            return Some(start);
        }
    }
    None
}

/// 处理一段**不在行内代码里**的文字：丢强调/删除标记，解析链接。
fn push_prose(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // 转义：`\*` 里的 `*` **不是**标记，整对原样保留。
            //
            // 为什么不还原成 `*`：还原它是「渲染」，而本批次只做大纲（见模块文档）。
            // 保留 `\` 的另一个好处是幂等 —— 把输出再喂一遍得到同样的结果。
            '\\' => {
                out.push('\\');
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            // 强调与删除：标记本身丢掉，内容留在原地。
            '*' | '~' => {}
            // 链接 / 图片：`[文字](地址)` 与 `![文字](地址)`，只留文字。
            '[' => {
                let mut inner = String::new();
                let mut depth = 1usize;
                let mut closed = false;
                for d in chars.by_ref() {
                    match d {
                        '[' => {
                            depth += 1;
                            inner.push(d);
                        }
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                closed = true;
                                break;
                            }
                            inner.push(d);
                        }
                        _ => inner.push(d),
                    }
                }
                if closed {
                    // 紧接着若是 `(`，把地址吃掉；否则 `[文字]` 就是普通方括号。
                    if chars.peek() == Some(&'(') {
                        chars.next();
                        let mut paren = 1usize;
                        for d in chars.by_ref() {
                            match d {
                                '(' => paren += 1,
                                ')' => {
                                    paren -= 1;
                                    if paren == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // 文字里可能还有强调标记。
                    push_prose(out, &inner);
                } else {
                    out.push('[');
                    out.push_str(&inner);
                }
            }
            // 图片的 `!` 紧跟在 `[` 前：它已经因为上面那一支被吃掉了。
            '!' => {
                if chars.peek() != Some(&'[') {
                    out.push('!');
                }
            }
            _ => out.push(c),
        }
    }
}

/// **批次 4.1 的核心**：一段 Markdown 字节 → 标题列表（`parent` 已填好）。
///
/// 返回 `(节点表, 是不是撞到了上界)`。
///
/// # 它做三件事，顺序不能反
///
/// ① [`split_lines`] 切行并标出围栏（跨行状态）；
/// ② 逐行问 [`heading_level`]（纯行内判断）；
/// ③ [`build_tree`] 用「最近一个比我浅的」补父子关系。
///
/// # 它**不做**什么
///
/// 不读文件（字节由调用方给）、不碰渲染、不认 Setext（见模块文档）、不认
/// HTML 块里的 `#`（那需要块级解析，是 4.3 的事）。
pub fn parse(bytes: &[u8]) -> (Vec<Node>, bool) {
    let lines = split_lines(bytes);
    let mut nodes: Vec<Node> = Vec::new();
    let mut truncated = false;
    for line in lines {
        if line.bytes.is_empty() {
            continue;
        }
        let Some(level) = heading_level(line.bytes) else {
            continue;
        };
        if nodes.len() >= MAX_NODES {
            truncated = true;
            break;
        }
        let raw = String::from_utf8_lossy(heading_body(line.bytes));
        let text = truncate_text(&strip_inline(&raw));
        nodes.push(Node {
            level,
            line: line.line_no,
            text,
            parent: None,
            depth: u32::from(level).saturating_sub(1),
        });
    }
    build_tree(&mut nodes);
    (nodes, truncated)
}

/// 把标题文字截到 [`MAX_TEXT_BYTES`]（**按字符边界**，末尾留 `…`）。
fn truncate_text(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_TEXT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 3);
    out.push_str(&text[..end]);
    out.push('…');
    out
}

/// 给节点表补父子关系。**层级跳跃与多个 h1 的判据全在这里。**
///
/// # 算法
///
/// 维护一个「当前路径」栈（下标）；对每个节点，把栈里**层级 ≥ 自己**的弹出，
/// 剩下栈顶就是父。于是：
///
/// - `# A` → 栈空 ⇒ 根；栈 `[A]`
/// - `### B` → 弹出 ≥3 的（没有）；栈顶 A（层级 1 < 3）⇒ B 的父是 A，`depth = 2`。
///   **跳级不补假节点**：B 的 `depth` 是 2（`###` → 2），但它挂在 A 下面 ——
///   缩进看起来比「A 的子标题」深一档，这正是原文的样子。
/// - `## C` → 弹出 ≥2 的（B）；栈顶 A ⇒ C 的父是 A；栈 `[A, C]`
/// - `# D` → 弹出 ≥1 的（C、A）⇒ 根（第二个 h1 也是根）
///
/// # 为什么用栈而不是「扫一遍找前一个更浅的」
///
/// 后者是 O(n²)：2000 个标题 = 400 万次比较，而它每次按 `Ctrl+Shift+O` 都跑一遍。
/// 栈是 O(n)，而且它把「父是谁」定义得更清楚（就是「当前路径上最后一个比我浅的」）。
fn build_tree(nodes: &mut [Node]) {
    let mut stack: Vec<usize> = Vec::with_capacity(8);
    for i in 0..nodes.len() {
        let level = nodes[i].level;
        while let Some(&top) = stack.last() {
            if nodes[top].level >= level {
                stack.pop();
            } else {
                break;
            }
        }
        nodes[i].parent = stack.last().copied();
        stack.push(i);
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 树：节点表 + 可见行
// ══════════════════════════════════════════════════════════════════════

/// 大纲本身（一棵已经解析好的标题树）。
///
/// # 它持有的一切都是「已经读过的」
///
/// 与 `filetree::Tree` 相反：那棵树的字段是**懒读**出来的，这里的字段是
/// [`parse`] 一次算完的 —— 因为「读全文」这件事只有一个入口（[`read_file`]），
/// 而它只在用户按 `Ctrl+Shift+O` 之后发生。于是「启动时它不存在」是一个
/// `Option` 的 `None`，而不是一段「提前返回」的逻辑。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    /// 标题节点（行号升序）。
    nodes: Vec<Node>,
    /// 解析时撞到上界了吗（读字节 / 认节点任一）。
    truncated: bool,
    /// 文件比 [`MAX_BYTES`] 大吗（只用于把「截断」说得更准确）。
    bytes_truncated: bool,
    /// 空树时侧栏画的那一行占位文字。
    ///
    /// Markdown 是「（这个文件里没有标题）」，代码符号树是
    /// 「（这个文件里没有符号）」—— 两者共用同一套行布局与虚拟化，只有这一句
    /// 不同。
    placeholder: &'static str,
    /// 解析花了多久（诊断：`PDC_DEBUG_OUTLINE=1` 与 `--outline-probe` 印它）。
    pub parse_us: u64,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            truncated: false,
            bytes_truncated: false,
            placeholder: PLACEHOLDER,
            parse_us: 0,
        }
    }
}

impl Tree {
    /// 从字节建一棵树（[`parse`] 的包装，保留截断原因）。
    pub fn from_bytes(bytes: &[u8], bytes_truncated: bool) -> Self {
        let t0 = std::time::Instant::now();
        let (nodes, nodes_truncated) = parse(bytes);
        Self {
            nodes,
            truncated: nodes_truncated || bytes_truncated,
            bytes_truncated,
            placeholder: PLACEHOLDER,
            parse_us: t0.elapsed().as_micros() as u64,
        }
    }

    /// **切片 C2**：用现成的节点表建一棵树（代码符号树的入口）。
    ///
    /// 节点表的 `parent` / `depth` 由调用方（`symbols`）算好，本函数**不**再调
    /// [`build_tree`]：符号层级来自花括号 / 缩进，不是 Markdown 的标题级数。
    pub fn from_nodes(
        nodes: Vec<Node>,
        truncated: bool,
        placeholder: &'static str,
        parse_us: u64,
    ) -> Self {
        Self {
            nodes,
            truncated,
            bytes_truncated: truncated,
            placeholder,
            parse_us,
        }
    }

    /// 一个标题都没有吗（侧栏要显示一行占位）。
    ///
    /// 生产路径判的是 [`Tree::rows`] 给出的占位行（`index == usize::MAX`），所以这个
    /// 访问器是给测试与诊断留的。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// 标题数。
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// 撞到上界了吗（侧栏要如实标「已截断」）。
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// 是不是**只**因为文件太大而截断（与「标题太多」分开报，便于诊断）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_bytes_truncated(&self) -> bool {
        self.bytes_truncated
    }

    /// 节点表的只读视图（诊断 / 测试）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// 第 `i` 个标题（`None` = 越界）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn node(&self, i: usize) -> Option<&Node> {
        self.nodes.get(i)
    }

    /// **虚拟化的唯一入口**：把第 `first` 行起的 `max` 行摊成绘制行。
    ///
    /// # `max` 参数是这个方法的全部意义
    ///
    /// 与 `filetree::Tree::rows` / `results::List::rows` 逐字同一条纪律：一个 2000 节点
    /// 的大纲若被整段线性化，每帧都要分配 2000 个 [`OutlineRow`]（每个含一个 `String`），
    /// 而屏幕上只画得下三十来行。`max` 让「画一屏」的成本只与**窗口高度**有关。
    ///
    /// `skip`/`take` 必须在 `map` **之前** —— 反过来的形状（先 `map` 全部再 `take`）
    /// 会构造 `len()` 个 `OutlineRow`，而那正是批次 3.2 用 `results::ROWS_BUILT`
    /// 钉住的坑。
    pub fn rows(&self, first: usize, max: usize) -> Vec<OutlineRow> {
        if max == 0 {
            return Vec::new();
        }
        // 空树：**恰好一行**占位（空侧栏会让人以为面板坏了，见模块文档）。
        if self.nodes.is_empty() {
            return vec![OutlineRow {
                index: usize::MAX,
                depth: 0,
                text: self.placeholder.to_string(),
                line: 0,
            }];
        }
        self.nodes
            .iter()
            .enumerate()
            .skip(first)
            .take(max)
            .map(|(i, n)| OutlineRow {
                index: i,
                depth: n.depth,
                text: n.text.clone(),
                line: n.line,
            })
            .collect()
    }

    /// 可画的总行数（空树时是 **1** —— 占位那一行）。
    ///
    /// 交给 `app::refresh_outline` 算滚动夹紧，与 `results::rows_to_count` 同一个用途。
    pub fn row_count(&self) -> usize {
        self.nodes.len().max(1)
    }

    /// **批次 4.2**：把「第 `first` 个**显示行**起的 `max` 行」摊成绘制行。
    ///
    /// # 与 [`Tree::rows`] 的唯一区别
    ///
    /// `rows` 的 `first` 是**节点下标**（不折叠时两者恰好相同）。折叠之后「第 k 个
    /// 可见行」不是一个节点下标，而是映射表（`fold::Folds::disp`）给出的东西。
    ///
    /// 调用方（`app::refresh_outline`）把这个函数换成 `rows` 的那一行即可 ——
    /// 于是 `rows` 的虚拟化纪律（`skip`/`take` 在 `map` 之前）与
    /// `rows_only_touches_the_visible_slice` 的断言全部继续成立。
    ///
    /// # `visible` 的契约
    ///
    /// `visible[i]` = 第 i 个**可见**节点的下标；`None` = 不折叠（= 就是 `0..len`）。
    /// 传 `None` 时本函数**就是** `rows(first, max)`（同一段代码）。
    pub fn visible_rows(
        &self,
        first: usize,
        max: usize,
        visible: Option<&[usize]>,
    ) -> Vec<OutlineRow> {
        match visible {
            None => self.rows(first, max),
            Some(list) => {
                if max == 0 {
                    return Vec::new();
                }
                if self.nodes.is_empty() {
                    return self.rows(0, 1);
                }
                list.iter()
                    .skip(first)
                    .take(max)
                    .filter_map(|i| self.nodes.get(*i))
                    .enumerate()
                    .map(|(k, n)| OutlineRow {
                        index: list[first + k],
                        depth: n.depth,
                        text: n.text.clone(),
                        line: n.line,
                    })
                    .collect()
            }
        }
    }
}

/// 空大纲的那一行占位。
///
/// 为什么它是一句话而不是空白：用户按 `Ctrl+Shift+O` 之后看到一块空白的侧栏，会以为
/// 「面板坏了」或「这文件没有标题」（后者可能是真的）。一句话把两种情况分开 ——
/// 说「这个文件里没有标题」就是在说「我看过了，真的没有」。
pub const PLACEHOLDER: &str = "（这个文件里没有标题）";

/// 侧边栏上的一行（`Tree::rows` 的输出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineRow {
    /// 节点下标（`usize::MAX` = 占位行，点它什么都不做）。
    pub index: usize,
    /// 缩进层级（h1 = 0）。
    pub depth: u32,
    /// 显示文字（已剥标记、已按 [`MAX_TEXT_BYTES`] 截断）。
    pub text: String,
    /// 行号（**1 基**；占位行是 0）。
    pub line: u64,
}

// ══════════════════════════════════════════════════════════════════════
// 5. 布局与命中（几何只有这一条链）
// ══════════════════════════════════════════════════════════════════════

/// 侧边栏的默认逻辑宽度（96 DPI）。
///
/// 与文件树同一个数（[`crate::filetree::PANEL_WIDTH`]）：两者是同一类面板，用户
/// 在 `Ctrl+B` 与 `Ctrl+Shift+O` 之间切换时不该看到一块突然变窄/变宽的侧栏。
/// 标题比文件名长得多，但 `DT_END_ELLIPSIS` 会截断它，而「哪个标题在哪一层」
/// 才是这个面板要回答的问题。
pub const PANEL_WIDTH: i32 = 240;

/// 侧边栏的最小宽度（与文件树同值）。
pub const MIN_PANEL_WIDTH: i32 = 120;

/// 侧边栏的最大宽度（与文件树同值）。
pub const MAX_PANEL_WIDTH: i32 = 640;

/// 一行的缩进步长（逻辑像素）。与 `filetree::INDENT_STEP` 同值。
pub const INDENT_STEP: i32 = 14;

/// 一个逻辑矩形（客户区坐标，物理像素 —— 由 [`layout`] 乘好 `scale`）。
///
/// 与 `filetree::TreeRect` / `results::Rect` 同一条纪律：**不用 `RECT`**（那是 Win32
/// 类型），于是本模块能在不建窗口的单测里被断言。不共用那三个类型：三个模块的几何
/// 语义不同（「树的行」「结果」「标题」），共用会让 4.2 的折叠改动波及另外两个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// 左缘（含）。
    pub left: i32,
    /// 上缘（含）。
    pub top: i32,
    /// 右缘（不含）。
    pub right: i32,
    /// 下缘（不含）。
    pub bottom: i32,
}

impl Rect {
    /// 命中的点是否落在**内部**（左闭右开、上闭下开）。
    ///
    /// 与 `filetree::TreeRect::contains` 逐字相同 —— 两个边界归属必须唯一，
    /// 否则相邻两行的交界处会同时命中（或都不命中）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 边界的机器形态 `(left, top, right, bottom)` —— 给 `RECT` 用。
    ///
    /// 绘制层用 `layout.rows` 的四个字段直接构 `RECT`（两处都是四个 `i32`），所以
    /// 这个访问器目前只有测试用；留着它是为了让 `outline::Rect → RECT` 这条转换
    /// **只需要一处**就能加（与 `results::Rect::edges` 同一个约定）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn edges(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.right, self.bottom)
    }

    /// 宽（可能为 0）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }
}

/// 一帧的大纲侧栏布局。
///
/// 与 `filetree::TreeLayout` / `results::Layout` 同一个用法：`app::paint` 照着它画，
/// `app::apply_click` 照着它测 —— **两者用的是同一个值**。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// 整块面板（`None` = 这一帧不画大纲）。
    pub panel: Option<Rect>,
    /// 每一行的矩形（长度 = 这一帧可见的行数）。
    pub rows: Vec<Rect>,
    /// 这一帧从第几个节点开始画（滚动后的行号；0 = 从第一个标题开始）。
    pub first_row: usize,
}

impl Layout {
    /// 这一帧画不画大纲。
    ///
    /// 生产路径不调它（`paint` 判 `frame.outline.is_some()`）—— 它是单测里
    /// 「关掉时没有面板」那条断言的入口，与 `filetree::TreeLayout::is_visible` 同一个用法。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_visible(&self) -> bool {
        self.panel.is_some()
    }

    /// 正文 / 标签栏 / 顶部通道从哪个 x 开始。
    ///
    /// **这是大纲与那些组件之间唯一的关系表达式**（与 `filetree::TreeLayout::right_edge`
    /// 逐字同一条）：侧边栏开着时它们全部右移，关着时回到 0。返回 0 与「大纲不存在」
    /// 是同一个值 —— 于是关掉大纲之后，绘制路径与 4.1 之前**逐字节相同**。
    pub fn right_edge(&self) -> i32 {
        self.panel.map(|p| p.right).unwrap_or(0)
    }

    /// 某个 `(x, y)` 落在第几行里（屏幕行序，含 `first_row` 偏移）。
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| i + self.first_row)
    }
}

/// 大纲的**三角列**宽（逻辑像素，96 DPI）：点击 x 落在 `[缩进左缘, 缩进左缘 + 它)`
/// 里才算「点了三角」。
///
/// # 为什么要一块明确的命中区，而不是「点整行就展开」
///
/// 整行点击在 4.1 里是**跳转**（「跳到这一节」），那是最常用的动作。若点整行就折叠，
/// 用户想看某一节时会先把它折起来 —— 一次误触就要两次点击才能回到原状。
/// 所以三角单独占一小块（16 px ≈ 两个字宽），其余部分仍然是跳转。
///
/// 16 这个数：`INDENT_STEP` 是 14，字宽在 96 DPI 下约 7 px —— 一块 16 px 的方格
/// 在视觉上刚好与「一行缩进」等宽，点起来不费劲，也不会吃掉标题的第一个字。
pub const TRIANGLE_WIDTH: i32 = 16;

/// 三角在行内的左缘（逻辑像素）：**缩进左缘之前**那一块。
///
/// 为什么要往前放：标题文字从 `row_indent(depth)` 起笔，而深度 0（h1）的缩进是 0
/// —— 三角若放在 0 也会压在文字上。所以三角放在 `max(0, indent - TRIANGLE_WIDTH/2)`，
/// 深层的标题自然不会与文字打架，h1 的三角则紧贴面板左缘（那里本来就只有 4 px 的
/// 内边距）。
pub fn triangle_rect(rect: Rect, depth: u32, scale: f32) -> Rect {
    let indent = row_indent(depth, scale);
    let w = scale_px(TRIANGLE_WIDTH, scale).max(1);
    let left = (indent - w / 2).max(rect.left);
    Rect {
        left,
        top: rect.top,
        right: (left + w).min(rect.right),
        bottom: rect.bottom,
    }
}

/// 一次点击命中大纲侧栏的什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// 点在第 `index` 行（**屏幕行序** = 含 `first_row` 偏移）。
    ///
    /// 是不是占位行、该跳到第几行，由调用方拿它去问 `Tree::rows` 的结果 ——
    /// 本模块不在命中测试里做那个决定（那需要知道 `Tree`，而 `hit_test` 只认 [`Layout`]）。
    Row(usize),
    /// 点在面板里、但不在任何一行上（面板底部、行与行之间）—— **吞掉**这次点击。
    ///
    /// 与 `filetree::TreeHit::Gap` 同一条理由：点歪 1 px 不该让光标跳到正文。
    Gap,
    /// 不在面板里（或者这一帧没画大纲）—— 交给标签栏 / 正文的命中测试。
    None,
}

/// 算一帧的大纲侧栏布局。
///
/// # 输入
///
/// - `client_height`：客户区高度（物理像素）。
/// - `status_height`：状态栏高度（侧栏不进状态栏那一条）。
/// - `header_height`：顶部标题条的高度（物理像素；`0` = 不要标题条）。
/// - `width`：侧栏宽度（物理像素，由 [`panel_width`] 夹出来）。
/// - `count`：可画的行数（`Tree::row_count()` —— 空树时是 1，见那里）。
/// - `scroll_rows`：从第几行开始画。
/// - `row_height`：行高（物理像素）。
///
/// # 为什么行矩形只算「放得下的那几行」
///
/// `count` 可能是几千，而窗口只放得下三十行。全部算出来意味着每帧分配几千个
/// [`Rect`] —— 与 `filetree::layout` 逐字同一条理由。
/// [`layout_in`] 的经典入口：面板从客户区 `y = 0` 起。
#[cfg_attr(not(test), allow(dead_code))]
pub fn layout(
    client_height: i32,
    status_height: i32,
    header_height: i32,
    width: i32,
    count: usize,
    scroll_rows: usize,
    row_height: i32,
) -> Layout {
    layout_in(
        client_height, status_height, header_height, width, count, scroll_rows, row_height, 0,
    )
}

/// **阶段六批次 3**：与 [`layout`] 相同，但面板从 `top_offset` 起。
pub fn layout_in(
    client_height: i32,
    status_height: i32,
    header_height: i32,
    width: i32,
    count: usize,
    scroll_rows: usize,
    row_height: i32,
    top_offset: i32,
) -> Layout {
    if width <= 0 || client_height <= 0 {
        return Layout::default();
    }
    let bottom = (client_height - status_height).max(0);
    let base = top_offset.max(0).min(bottom);
    let top = (base + header_height.max(0)).min(bottom);
    let panel = Rect {
        left: 0,
        top: base,
        right: width,
        bottom,
    };
    let row_h = row_height.max(1);
    let capacity = ((bottom - top).max(0) / row_h) as usize;
    let mut rects = Vec::with_capacity(capacity.min(count.saturating_sub(scroll_rows)));
    let mut y = top;
    let n = capacity.min(count.saturating_sub(scroll_rows));
    for _ in 0..n {
        if y + row_h > bottom {
            break;
        }
        rects.push(Rect {
            left: 0,
            top: y,
            right: width,
            bottom: y + row_h,
        });
        y += row_h;
    }
    Layout {
        panel: Some(panel),
        rows: rects,
        first_row: scroll_rows,
    }
}

/// 命中测试：客户区坐标 `(x, y)` 落在大纲侧栏的哪里。
///
/// 与 `filetree::hit_test` 同一个形状与同一条纪律：只认已经算好的 [`Layout`]，
/// 于是「看到的位置」与「点到的位置」共用一个布局值。
pub fn hit_test(layout: &Layout, x: i32, y: i32) -> Hit {
    let Some(panel) = layout.panel else {
        return Hit::None;
    };
    if !panel.contains(x, y) {
        return Hit::None;
    }
    match layout.row_at(x, y) {
        Some(i) => Hit::Row(i),
        // 在面板里、但不在任何一行上：吞掉（与标签栏的间隙同一条理由）。
        None => Hit::Gap,
    }
}

/// 侧边栏宽度：把 `PANEL_WIDTH × scale` 夹进 `[MIN, min(MAX, 客户区宽/2)]`。
///
/// 与 `filetree::panel_width` 逐字同一条判据（同一个理由：窗口很窄时侧栏不能吃掉正文）。
/// 复制一份而不是调那个函数：两个模块的面板宽度是**两个独立的取舍**（大纲可能将来想
/// 宽一点），而共用一个函数会让「改文件树的宽度」意外改掉大纲的。
pub fn panel_width(client_width: i32, scale: f32) -> i32 {
    if client_width <= 0 {
        return 0;
    }
    let want = scale_px(PANEL_WIDTH, scale);
    let min = scale_px(MIN_PANEL_WIDTH, scale);
    let max = scale_px(MAX_PANEL_WIDTH, scale).min(client_width / 2);
    if max < min {
        return (client_width / 2).max(0);
    }
    want.clamp(min, max)
}

/// 把逻辑像素乘上缩放系数（与 `view::scale_px` / `filetree` 里那个副本同一个口径）。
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

/// 这些行里最深的缩进（绘制层用它决定「名字从哪一列起」）。
///
/// # 为什么需要它
///
/// 与文件树的区别：树的名字左缘是**固定**的（`缩进 × depth`），因为文件名短。
/// 标题可能很深（h6）也可能很浅（h1），若每行各自缩进，h1 的标题会从 x = 0
/// 起笔、紧贴面板边缘 —— 而面板右边还要留一列给 `DT_END_ELLIPSIS`。
/// 所以绘制层整体留一个 `pad`，本函数只回答「一屏里最深缩进到几档」。
///
/// 生产路径**不调**它：`draw_outline_panel` 用 `panel.depths[i]` 逐行算缩进
/// （那样每行都只读自己那一格，不必先扫一遍求最大值）。留着它是给「将来想让
/// 名字列对齐」那类改动一个现成的入口，也是 `indentation_is_one_step_per_level`
/// 的断言对象。
#[cfg_attr(not(test), allow(dead_code))]
pub fn deepest_depth(rows: &[OutlineRow]) -> u32 {
    rows.iter().map(|r| r.depth).max().unwrap_or(0)
}

// ══════════════════════════════════════════════════════════════════════
// 6. 测试
// ══════════════════════════════════════════════════════════════════════

/// 让**所有**碰真实 `read_file` 的测试串行 —— [`OUTLINE_READS`] 是进程级计数器。
///
/// # 为什么需要它（批次 2.2 在 `filetree::real_fs_lock` 上踩过的同一个坑）
///
/// 本模块的文档说「测试断言的是**差**，所以测试之间的先后顺序不影响结论」。那句对
/// **顺序**成立，对**并发**不成立：`reading_a_file_counts_exactly_once` 断言差**恰好
/// 等于 1** —— 同一时刻另一个测试读一次文件，它就变成 2。`cargo test` 默认多线程，
/// 所以这一条必须与别的一起排队。
///
/// 那一条测试第一次跑就红了（实测 2），而它单独跑恒绿 —— 正是「并行干扰」的指纹。
/// 修法与 2.1 的 `real_fs_lock` 同一条：读**类似**文件的其他模块（`chain`、`projectdocs`
/// 的打开路径）各自的计数器是独立的，所以本锁只管本模块。
///
/// # 为什么 poison 之后继续
///
/// 与项目其余测试锁同一条纪律：一个测试 panic 之后，后面的测试仍然应当跑完。
#[cfg(test)]
pub(crate) fn outline_reads_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_budget_is_range_checked() {
        assert_eq!(max_bytes(), MAX_BYTES, "缺省 1 MiB");
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                set_max_bytes_mb(1);
            }
        }
        let _g = Guard;
        set_max_bytes_mb(0);
        assert_eq!(max_bytes(), 1 << 20, "下界");
        set_max_bytes_mb(999);
        assert_eq!(max_bytes(), 64 << 20, "上界");
    }

    /// 把所有标题摊成 `(层级, 行号, 文字)` 便于逐条断言。
    fn heads(src: &str) -> Vec<(u8, u64, String)> {
        let (nodes, _) = parse(src.as_bytes());
        nodes
            .iter()
            .map(|n| (n.level, n.line, n.text.clone()))
            .collect()
    }

    fn texts(src: &str) -> Vec<String> {
        parse(src.as_bytes())
            .0
            .into_iter()
            .map(|n| n.text)
            .collect()
    }

    // ══════════════════════════════════════════════════════════════════
    // 铁律 2：解析不读，读只在一处
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn parsing_bytes_reads_nothing() {
        // 这条测试守的是「解析是纯函数」。它怎么才会红：
        //   ① `parse` 里出现任何 `std::fs` 调用（比如「顺便读一下同目录的图片」）；
        //   ② `split_lines` / `heading_level` 里有人加了「探测文件编码」的 IO。
        //
        // 计数器是进程级的，所以断言用的是**增量**。而增量判据是「**恰好 0**」——
        // 与 `reading_a_file_counts_exactly_once` 那三条同一把锁，否则并发的一次真读
        // 会让它变成 1（那三条拿的正是这把）。
        let _serial = outline_reads_lock();
        let before = reads();
        // 一份含全部边界的语料：围栏内、围栏外、CRLF、跳级、空标题、超长行。
        let src = concat!(
            "# 一\r\n",
            "```rust\n# 不是标题\n```\n",
            "### 跳级\n",
            "#\n",
            "# \n",
            "    # 四空格不是标题\n",
            "   ## 三空格是标题\n",
            "####### 七连不是标题\n",
            "#tag 不是标题\n",
        );
        let (nodes, _) = parse(src.as_bytes());
        assert!(!nodes.is_empty());
        let _ = Tree::from_bytes(src.as_bytes(), false);
        let _ = Tree::default().rows(0, 30);
        let _ = layout(600, 34, 20, 240, 10, 0, 20);
        let _ = panel_width(1600, 1.0);
        let after = reads();
        assert_eq!(
            after - before,
            0,
            "解析（含全部边界语料）一次文件都不许读（实测读了 {} 次）",
            after - before
        );
    }

    #[test]
    fn reading_a_file_counts_exactly_once() {
        // 「读」的增量必须是 **1**：0 说明读取绕过了计数器（那会让上面那条断言变假），
        // 2 说明分块读了两次（那是「成本与文件大小成正比」的另一种写法）。
        let _serial = outline_reads_lock();
        let base = projectdocs_testutil::TempDir::new("shell/outline", "read-once");
        base.write("a.md", b"# T\n## U\n");
        let before = reads();
        let got = read_file(&base.path().join("a.md")).expect("读得到");
        let delta = reads() - before;
        assert_eq!(delta, 1, "一次读文件的增量必须是 1（实测 {delta}）");
        assert_eq!(got.bytes, b"# T\n## U\n");
        assert!(!got.truncated);
    }

    #[test]
    fn reading_stops_at_the_byte_bound_and_says_so() {
        // 上界必须**如实标截断**（与 `chain` 的 `#文本` 同一条纪律）：
        // 一个超过 MAX_BYTES 的文件，`truncated` 必须是 true，而且读到的字节数
        // 恰好是上界。它怎么才会红：`take(MAX_BYTES)` 被删掉（读到全文）。
        let _serial = outline_reads_lock();
        let base = projectdocs_testutil::TempDir::new("shell/outline", "byte-cap");
        let mut body = Vec::with_capacity(MAX_BYTES + 64);
        body.extend_from_slice("# 标题\n".as_bytes());
        // 剩下的用非标题行填满（每行都很短，保证行号计数走很多行）。
        while body.len() < MAX_BYTES + 32 {
            body.extend_from_slice("正文正文正文\n".as_bytes());
        }
        base.write("big.md", &body);
        let got = read_file(&base.path().join("big.md")).expect("读得到");
        assert_eq!(got.bytes.len(), MAX_BYTES, "读到的字节数必须停在上界");
        assert!(got.truncated, "超过上界必须如实标截断");
    }

    #[test]
    fn a_file_that_exactly_fills_the_cap_is_not_reported_truncated() {
        // 边界：**恰好** MAX_BYTES 的文件不是「截断」。它怎么才会红：
        // `truncated` 改成 `bytes.len() >= MAX_BYTES` —— 那会给一个刚好 1 MiB 的
        // 文件标上一个假的「已截断」，而用户会去找那丢失的尾部。
        let _serial = outline_reads_lock();
        let base = projectdocs_testutil::TempDir::new("shell/outline", "exact-cap");
        base.write("exact.md", &vec![b'x'; MAX_BYTES]);
        let got = read_file(&base.path().join("exact.md")).expect("读得到");
        assert_eq!(got.bytes.len(), MAX_BYTES);
        assert!(!got.truncated, "正好读满不算截断");
    }

    // ══════════════════════════════════════════════════════════════════
    // 标题判据：与 highlight 对齐的那几条
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn atx_headings_need_a_space_after_the_hashes() {
        // 判据原文（`scan_markup_prefix` 的 `b'#'` 分支）：1..=6 个 `#` + **一个空格**。
        assert_eq!(heading_level(b"# T"), Some(1));
        assert_eq!(heading_level(b"###### T"), Some(6));
        assert_eq!(heading_level(b"#T"), None, "`#tag` 不是标题");
        assert_eq!(heading_level(b"####### T"), None, "7 个 `#` 超出 ATX");
        assert_eq!(heading_level(b"#"), None, "行尾没有空格");
        assert_eq!(heading_level(b"# "), Some(1), "只有空格也是标题（文本为空）");
        // 缩进容差：≤3 空格算标题，4 个空格是代码块。
        assert_eq!(heading_level(b"   ## T"), Some(2));
        assert_eq!(heading_level(b"    # T"), None, "4 个空格是代码块");
        assert_eq!(heading_level(b"##\tT"), None, "Tab 不是空格（与 scan 一致）");
    }

    #[test]
    fn headings_inside_fences_are_not_headings() {
        // 这是本模块最容易错的地方。它怎么才会红：`split_lines` 的围栏状态机被删掉
        // （于是 `# 不是标题` 会变成大纲的第一条）。
        let src = "# 真标题\n```\n# 围栏里\n## 也不是\n```\n## 围栏外\n";
        assert_eq!(
            texts(src),
            vec!["真标题".to_string(), "围栏外".to_string()],
            "围栏内的 `#` 不是标题"
        );
        // `~~~` 围栏同样。
        let src = "# A\n~~~\n# B\n~~~\n# C\n";
        assert_eq!(texts(src), vec!["A".to_string(), "C".to_string()]);
        // 围栏可以带语言名。
        let src = "# A\n```rust\n# B\n```\n# C\n";
        assert_eq!(texts(src), vec!["A".to_string(), "C".to_string()]);
        // 未闭合的围栏：后面整份都是代码（与 CommonMark / `highlight` 一致）。
        let src = "# A\n```\n# B\n# C\n";
        assert_eq!(texts(src), vec!["A".to_string()]);
    }

    #[test]
    fn crlf_fences_still_open_and_close() {
        // CRLF 下 `` ```\r `` 若没剥掉 `\r`，「整行都是反引号」的判定会失败 →
        // 围栏永远关不掉 → 后面整份文档都被当成代码。它怎么才会红：
        // `split_lines` 里的 `strip_suffix(b"\r")` 被删掉。
        let src = "# 一\r\n```\r\n# 围栏里\r\n```\r\n## 二\r\n";
        assert_eq!(
            texts(src),
            vec!["一".to_string(), "二".to_string()],
            "CRLF 下围栏必须仍然开得起来、关得掉"
        );
    }

    #[test]
    fn setext_underlines_are_not_headings() {
        // 明确不认 Setext（见模块文档那三条理由）。它怎么才会红：
        // 有人给 `parse` 加了「上一行 + `===` → h1」的逻辑。
        let src = "标题一\n===\n\n标题二\n---\n";
        assert_eq!(texts(src), Vec::<String>::new(), "Setext 一律不是标题");
        // 而且 `---` 不会被误认成 `-` 列表或标题。
        assert_eq!(heading_level(b"==="), None);
        assert_eq!(heading_level(b"---"), None);
    }

    #[test]
    fn line_numbers_are_one_based_and_count_every_line() {
        // 行号必须与 `Ctrl+G` / `文件:行` 的 1 基口径一致。它怎么才会红：
        // `line_no` 从 0 起。
        let src = "前言\n\n# 第一\n\n正文\n## 第二\n";
        let got: Vec<(u8, u64, String)> = heads(src);
        assert_eq!(got[0].1, 3, "`# 第一` 在第 3 行");
        assert_eq!(got[1].1, 6, "`## 第二` 在第 6 行");
        // 围栏里的行也占用行号（它们只是不被认成标题）。
        let src = "# A\n```\nx\n```\n# B\n";
        let got = heads(src);
        assert_eq!(got[1].1, 5, "围栏那三行照样占行号");
    }

    #[test]
    fn a_very_long_line_does_not_stall_the_parser() {
        // 一行 1 MiB 的「正文」不该让解析走过整个输入去判「是不是标题」——
        // 标题标记全在行首，[`MAX_LINE`] 之后的内容与判定无关。
        let mut src = String::from("# 短\n");
        src.push_str(&"x".repeat(MAX_LINE * 4));
        src.push_str("\n## 也短\n");
        assert_eq!(texts(&src), vec!["短".to_string(), "也短".to_string()]);
        // 超长行的开头若是标题，它仍然是标题（截断只影响行尾）。
        let mut src = String::from("# T");
        src.push_str(&"x".repeat(MAX_LINE * 4));
        src.push('\n');
        let got = texts(&src);
        assert_eq!(got.len(), 1);
        assert!(got[0].starts_with('T'));
    }

    #[test]
    fn an_empty_heading_keeps_its_slot() {
        // `# ` 是一节，只是没起名字。丢掉它会让后面的标题层级关系断掉。
        let got = texts("# \n## 有名\n");
        assert_eq!(got, vec![String::new(), "有名".to_string()]);
        // 只有 `#`（行尾无空格）不是标题 —— 与 `scan` 一致。
        assert!(texts("#\n").is_empty());
    }

    #[test]
    fn an_overlong_heading_text_is_truncated_on_a_char_boundary() {
        // 超长标题必须截断（内存），而且**不能**切在汉字的中间（那会得到一个
        // 替换字符，画在侧栏上就是「标题末尾有个问号」）。
        let long = "标".repeat(MAX_TEXT_BYTES);
        let src = format!("# {long}\n");
        let got = texts(&src);
        assert_eq!(got.len(), 1);
        assert!(got[0].len() <= MAX_TEXT_BYTES + 3, "截断后不该更长");
        assert!(got[0].ends_with('…'), "截断必须留一个可见的记号");
        assert!(got[0].chars().all(|c| c != '\u{FFFD}'), "不能切出半个字符");
    }

    // ══════════════════════════════════════════════════════════════════
    // 行内标记剥离
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn inline_markup_is_stripped_but_text_is_kept() {
        // 表格见模块文档「标题文本」。这条测试是那张表的可执行形式。
        assert_eq!(strip_inline("**粗**"), "粗");
        assert_eq!(strip_inline("*斜*"), "斜");
        assert_eq!(strip_inline("~~删~~"), "删");
        assert_eq!(strip_inline("`fn parse()`"), "fn parse()");
        assert_eq!(strip_inline("[文档](a.md)"), "文档");
        assert_eq!(strip_inline("![图](a.png)"), "图");
        assert_eq!(strip_inline("a [b](c) d"), "a b d");
        assert_eq!(strip_inline("**粗** 与 `代码`"), "粗 与 代码");
        // 行内代码里的 `*` 不是标记。
        assert_eq!(strip_inline("`a*b`"), "a*b");
        // 未闭合的反引号：剩下的全是正文（**连那一截正文都只出现一次**）。
        // 这条同时钉住一个真 bug：循环里若把 `after`（`open` 之后那一段）当整段交出去，
        // `open` 之前的正文会被 `push_prose` 处理两次 —— `a \` b` 变成 `a a \` b`。
        assert_eq!(strip_inline("a ` b"), "a ` b");
        // 闭合串的长度必须与开启串相等：`` `a`` `` 里的 2 连**不是** 1 连的闭合，
        // 所以整段没有闭合（反引号原样留着 —— 那是「这行不是行内代码」的诚实结果，
        // 而不是「猜作者想写什么」）。
        assert_eq!(strip_inline("`a``"), "`a``");
        assert_eq!(strip_inline("``a`b``"), "a`b");
        // 未闭合的方括号：原样保留（不吞掉后面的字）。
        assert_eq!(strip_inline("[未闭合"), "[未闭合");
        // 转义保持原样（还原它是「渲染」，不是本批次的事）。
        assert_eq!(strip_inline("\\*不斜\\*"), "\\*不斜\\*");
    }

    #[test]
    fn trailing_atx_closing_hashes_are_dropped() {
        // `## 标题 ##` 的正文是 `标题`；`# C#` 的正文是 `C#`（它前面没有空格）。
        assert_eq!(heading_body(b"# T #"), b"T");
        assert_eq!(heading_body(b"## T ##  "), b"T");
        assert_eq!(heading_body(b"# C#"), b"C#");
        assert_eq!(heading_body(b"#   T"), b"T");
        assert_eq!(heading_body(b"# T"), b"T");
    }

    // ══════════════════════════════════════════════════════════════════
    // 层级跳跃 / 多个 h1
    // ══════════════════════════════════════════════════════════════════

    fn parents(src: &str) -> Vec<Option<usize>> {
        parse(src.as_bytes()).0.into_iter().map(|n| n.parent).collect()
    }

    fn depths(src: &str) -> Vec<u32> {
        parse(src.as_bytes()).0.into_iter().map(|n| n.depth).collect()
    }

    #[test]
    fn a_level_jump_attaches_to_the_nearest_shallower_heading() {
        // `#` 直接到 `###`：父 = 最近一个比它浅的（h1），而 `depth` 是**实际的** 2
        // （`###` → 2）。不插假节点 —— 那会造出一个用户没写过的条目。
        let src = "# A\n### B\n";
        assert_eq!(parents(src), vec![None, Some(0)]);
        assert_eq!(depths(src), vec![0, 2], "跳级时缩进仍是实际级数减一");
        // 跳两级也接得上。
        let src = "# A\n##### E\n";
        assert_eq!(parents(src), vec![None, Some(0)]);
        // 跳到比根还浅是不可能的（1 是最浅），所以「第一个是 h3」时它是根。
        let src = "### 先来一个 h3\n";
        assert_eq!(parents(src), vec![None]);
        assert_eq!(depths(src), vec![2]);
    }

    #[test]
    fn several_h1s_are_all_roots() {
        // Markdown 允许一个文件里有多个 `#`。合并它们会丢掉章节边界，所以每个都是根。
        let src = "# 一\n## 一.一\n# 二\n## 二.一\n";
        assert_eq!(
            parents(src),
            vec![None, Some(0), None, Some(2)],
            "第二个 h1 也是根，它下面的 h2 挂它"
        );
    }

    #[test]
    fn a_deeper_heading_after_a_shallower_one_moves_the_parent() {
        // 经典形状：h1 → h2 → h3 → h2。第二个 h2 的父必须是 h1（不是前一个 h2）。
        let src = "# A\n## B\n### C\n## D\n### E\n";
        assert_eq!(parents(src), vec![None, Some(0), Some(1), Some(0), Some(3)]);
    }

    #[test]
    fn a_long_flat_list_of_equals_does_not_become_a_chain() {
        // 全是 h2 的文件：每个 h2 的父都是**同一个** h1（不是前一个 h2）。
        // 它怎么才会红：`build_tree` 里的 `>=` 被改成 `>`（那会让 h2 挂到 h2 下面）。
        let src = "# 根\n## a\n## b\n## c\n";
        assert_eq!(parents(src), vec![None, Some(0), Some(0), Some(0)]);
    }

    // ══════════════════════════════════════════════════════════════════
    // 虚拟化与上界
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn rows_only_touches_the_visible_slice() {
        // 5000 个标题里只给一屏 30 行。它怎么才会红：`skip`/`take` 被挪到 `map`
        // **之后**（那会构造 5000 个 `OutlineRow`，每个含一个 String）。
        let mut src = String::new();
        for i in 0..5000 {
            src.push_str(&format!("# 标题{i}\n"));
        }
        let tree = Tree::from_bytes(src.as_bytes(), false);
        assert_eq!(tree.len(), MAX_NODES, "节点数必须封顶");
        assert!(tree.is_truncated(), "封顶必须如实标截断");
        let rows = tree.rows(100, 30);
        assert_eq!(rows.len(), 30);
        assert_eq!(rows[0].index, 100, "第一行是第 100 个节点");
        assert_eq!(rows[29].index, 129);
    }

    #[test]
    fn an_empty_tree_still_gives_one_placeholder_row() {
        // 空侧栏会让人以为面板坏了。所以空树恰好给一行占位，而它的 `index` 是
        // `usize::MAX`（点击它什么都不做）。
        let tree = Tree::from_bytes(b"no headings here\n", false);
        assert!(tree.is_empty());
        assert_eq!(tree.row_count(), 1);
        let rows = tree.rows(0, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].index, usize::MAX);
        assert_eq!(rows[0].text, PLACEHOLDER);
        // 占位行不参与跳转（行号 0）。
        assert_eq!(rows[0].line, 0);
    }

    #[test]
    fn the_byte_cap_and_the_node_cap_are_reported_separately() {
        // 两个上界各有自己的理由（见常量文档），所以诊断要分得开它们。
        let tree = Tree::from_bytes(b"# x\n", true);
        assert!(tree.is_truncated());
        assert!(tree.is_bytes_truncated(), "字节截断要单独报");
        let mut src = String::new();
        for i in 0..(MAX_NODES + 10) {
            src.push_str(&format!("# {i}\n"));
        }
        let tree = Tree::from_bytes(src.as_bytes(), false);
        assert!(tree.is_truncated());
        assert!(!tree.is_bytes_truncated(), "那是「标题太多」，不是「文件太大」");
    }

    // ══════════════════════════════════════════════════════════════════
    // 布局 / 命中
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn layout_only_gives_rects_to_the_rows_that_fit() {
        // 2000 个节点、一屏放得下 37 行 ⇒ 只给 37 个矩形。它怎么才会红：
        // `layout` 按 `count` 而不是按容量分配。
        let l = layout(800, 34, 20, 240, 2000, 0, 20);
        assert!(l.is_visible());
        assert_eq!(l.rows.len(), 37);
        assert_eq!(l.right_edge(), 240);
        // 滚到第 100 行：矩形数仍是 37（不是 1900）。
        let l = layout(800, 34, 20, 240, 2000, 100, 20);
        assert_eq!(l.rows.len(), 37);
        assert_eq!(l.first_row, 100);
        // 行不足一屏时只给那么多（不给多余的空矩形）。
        let l = layout(800, 34, 20, 240, 3, 0, 20);
        assert_eq!(l.rows.len(), 3);
    }

    #[test]
    fn hit_testing_separates_rows_from_the_gaps_in_the_panel() {
        let l = layout(200, 0, 0, 240, 5, 0, 20);
        assert_eq!(hit_test(&l, 5, 5), Hit::Row(0));
        assert_eq!(hit_test(&l, 5, 25), Hit::Row(1));
        // 面板底部的空白（只有 5 行，面板高 200）。
        assert_eq!(hit_test(&l, 5, 150), Hit::Gap);
        // 面板 **右边** 是正文 —— 交出去。
        assert_eq!(hit_test(&l, 300, 5), Hit::None);
        // 没有面板：任何点都是 None（于是正文照常收到点击）。
        let empty = Layout::default();
        assert_eq!(hit_test(&empty, 5, 5), Hit::None);
        assert_eq!(empty.right_edge(), 0, "没有面板时左缘是 0");
    }

    #[test]
    fn hit_testing_adds_the_scroll_offset() {
        // 点了第 3 个可见行（y = 45，行高 20 ⇒ 第 2 行，0 基）、而这一帧是从第
        // 100 行开始画的 → 命中第 102 行。它怎么才会红：`row_at` 忘了加
        // `first_row`（那会让「点 A 跳 B」）。
        let l = layout(200, 0, 0, 240, 2000, 100, 20);
        assert_eq!(hit_test(&l, 5, 45), Hit::Row(102));
    }

    #[test]
    fn panel_width_never_eats_the_body() {
        // 与 `filetree::panel_width` 同一条纪律：窄窗口时退化成客户区的一半。
        assert_eq!(panel_width(1600, 1.0), PANEL_WIDTH);
        assert_eq!(panel_width(0, 1.0), 0);
        assert!(panel_width(400, 1.0) <= 200, "窄窗口侧栏不超过一半");
        assert_eq!(panel_width(1600, 2.0), PANEL_WIDTH * 2, "200% 下宽度翻倍");
    }

    // ══════════════════════════════════════════════════════════════════
    // 与 `highlight` 的对拍（本批次最容易分叉的地方）
    // ══════════════════════════════════════════════════════════════════

    /// 拿一份语料**同时**问两边：本模块认为哪些行是标题、`highlight` 把哪些行涂成
    /// `Style::Markup`。返回 `(大纲的行号集合, 高亮的行号集合, 全语料的标题列表)`。
    ///
    /// # 为什么是「涂成 Markup」而不是「问 highlight 这是不是标题」
    ///
    /// 因为 `highlight` 没有「这是不是标题」这个 API —— 它的输出是颜色区间。而
    /// `Style::Markup` 正是 Markdown 的**行首结构**（标题/引用/列表/围栏/表格/任务框）
    /// 那个样式（见 `DEF_MARKDOWN` 的 `meta_style`）。所以这里的判据是：
    /// **`#` 开头的行、若 highlight 把它整行涂成 `Markup`，那它在大纲里也必须是标题，
    /// 反之亦然**。两边一致就说明「什么算标题」是同一个判据。
    fn highlight_markup_lines(src: &str) -> std::collections::BTreeSet<u64> {
        use projectdocs_highlight::Style;
        let lines: Vec<&[u8]> = src
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l).as_bytes())
            .collect();
        // 码元数（UTF-16）—— **不是字节数**。`Spans::build` 用 `unit_starts` 把
        // 码元映回字节，所以 CJK 行给一个「字节数」的 `unit_count` 会让它把整行
        // 判成「码元数与字节流不一致」→ 整行默认色 → 对拍假红。
        // 第一版就是这么写的（`u16::try_from(len)`），被这条测试抓到了。
        let units: Vec<u16> = lines
            .iter()
            .map(|b| {
                let n = String::from_utf8_lossy(b).encode_utf16().count();
                u16::try_from(n).unwrap_or(u16::MAX)
            })
            .collect();
        let rows: Vec<projectdocs_highlight::LineIn<'_>> = lines
            .iter()
            .enumerate()
            .map(|(i, b)| projectdocs_highlight::LineIn {
                line_no: i as u64,
                bytes: b,
                unit_count: units[i],
                is_long: false,
            })
            .collect();
        let mut engine = projectdocs_highlight::Engine::new(
            projectdocs_text::Lang::Markdown,
            projectdocs_text::Tier::Full,
        );
        let out = engine.highlight_screen(0, &rows, |_| None);
        let mut marks = std::collections::BTreeSet::new();
        for (row, o) in rows.iter().zip(out.iter()) {
            if row.bytes.is_empty() {
                continue;
            }
            // 「这一行被涂成 Markup」的判据：把**码元**区间换算成字节区间，
            // 看它是否盖住了这一行参与排版的那段字节。
            //
            // # 为什么必须走 `unit_starts`（第一版在这里错了两次）
            //
            // `Spans` 的 `Run::start/end` 是**码元**下标，不是字节下标。CJK 的一个
            // 汉字是 1 个码元 / 3 个字节，所以「码元 end == 字节 len」只在纯 ASCII
            // 行上成立。第一版直接比 `b >= bytes.len()`，于是 `   ## 三空格`
            // （15 字节 / 9 码元）被判成「没涂色」—— 对拍立刻红了，而且**只红中文那一条**。
            //
            // `StyleBits` 另有容量上限（前 `SPAN_BYTES` 个**字节**），超出的部分由
            // `Scan::overflow` 铺满，所以判据取 `min(bytes.len(), SPAN_BYTES)`。
            let mut starts = Vec::new();
            projectdocs_highlight::attach::unit_starts(row.bytes, row.unit_count, &mut starts)
                .unwrap_or_default();
            let covered_upto = row.bytes.len().min(projectdocs_highlight::syntax::SPAN_BYTES);
            let byte_of = |unit: u16| -> usize {
                starts
                    .get(unit as usize)
                    .copied()
                    .unwrap_or(starts.len() as u32)
                    .min(covered_upto as u32) as usize
            };
            let covers = o
                .spans
                .as_slice()
                .iter()
                .any(|r| r.style == Style::Markup && byte_of(r.start) == 0 && byte_of(r.end) >= covered_upto);
            if covers {
                // 行号 1 基（本模块的口径）。
                marks.insert(row.line_no + 1);
            }
        }
        marks
    }

    #[test]
    fn the_fence_rule_agrees_with_the_highlight_crate() {
        // **本批次最重要的一条**：围栏判据不能与 `highlight` 分叉。
        //
        // # 语料覆盖的东西（每一条都曾经是一个潜在的坑）
        //
        // | 语料 | 想证明的 |
        // |---|---|
        // | `` ``` `` 里的 `# x` | 围栏内的 `#` 两边都不当标题 |
        // | ```` ```rust ```` 带语言名 | 围栏行本身两边都不是标题 |
        // | `    # 四空格` | 4 空格是代码块 → 两边都不是标题 |
        // | `   # 三空格`（含中文）| ≤3 空格 → 两边都是标题 |
        // | 未闭合围栏之后的 `# x` | 两边都当代码 |
        // | `\r\n` 行尾 | CRLF 下围栏仍开得起来 |
        // | `~~~` 围栏（含 `~~~rust`）| 两边都认 —— 这曾经是一条已知分叉，见下 |
        //
        // # `~~~` 为什么在语料里（它曾经**不在**）
        //
        // 4.1 时 `scan::markdown_fence` 只拿上下文里那一个 `end.close`
        // （= `` ``` ``）去比，于是 `~~~` **开不了**围栏：`~~~` 里的 `# x` 会被
        // 高亮涂成标题。那条分叉是**高亮层的缺陷**，当时不掩盖也不越界去改。
        //
        // 现在 `End` 能同时登记 `` ``` `` 与 `~~~`（`End::either`），`~~~` 打得开、
        // 也关得掉，于是它进主语料 —— 这条对拍从此也守着「波浪围栏不再分叉」。
        //
        // # 它怎么才会红
        //
        //   ① `is_fence` 的「≤3 前导空格」或「3 连以上」被改（例如改成 4 连）；
        //   ② `split_lines` 的围栏状态机被删（围栏里的 `#` 会被认成标题）；
        //   ③ `heading_level` 的空格判据被改（`#tag` 变成标题）。
        let src = concat!(
            "# 真标题\n",
            "```\n",
            "# 围栏里\n",
            "## 也不是\n",
            "```\n",
            "## 围栏外\n",
            "```rust\n",
            "# 带语言名的围栏里\n",
            "```\n",
            "~~~\n",
            "# 波浪围栏里\n",
            "## 也不是\n",
            "~~~\n",
            "~~~python\n",
            "# 带语言名的波浪围栏里\n",
            "~~~\n",
            "## 波浪围栏之外\n",
            "    # 四空格是代码块\n",
            "   ### 三空格是标题\n",
            "#tag 不是标题\n",
            "####### 七连不是标题\n",
            "#\n",
            "# \n",
            // 最后一段：未闭合的围栏 → 后面**整份**都是代码。
            "```\n",
            "# 末尾在未闭合围栏里\n",
        );
        let ours: std::collections::BTreeSet<u64> =
            parse(src.as_bytes()).0.iter().map(|n| n.line).collect();
        let theirs = highlight_markup_lines(src);
        // 只比「`#` 打头（或空）的行」—— 引用 / 列表 / 表格也会被涂成 Markup，
        // 而它们与本模块的标题判据无关。判据的边界就在这一句里。
        let candidate = |line_no: u64| -> bool {
            let text = src
                .split('\n')
                .nth((line_no - 1) as usize)
                .unwrap_or("");
            let t = text.trim_start_matches(' ');
            t.is_empty() || t.starts_with('#')
        };
        let ours_hash: std::collections::BTreeSet<u64> =
            ours.iter().copied().filter(|l| candidate(*l)).collect();
        let theirs_hash: std::collections::BTreeSet<u64> =
            theirs.iter().copied().filter(|l| candidate(*l)).collect();
        assert_eq!(
            ours_hash, theirs_hash,
            "大纲与 highlight 对「哪些行是标题」有分歧\n  大纲：{ours_hash:?}\n  高亮：{theirs_hash:?}"
        );
        // 而且**必须**有标题（否则一条「两边都认 0 个」的空断言也能绿）。
        assert!(!ours_hash.is_empty(), "语料里的真标题必须被认出来");
    }

    #[test]
    fn tilde_fences_agree_with_the_highlight_crate() {
        // **曾经是一个跨模块分叉，现在是「一致」的直接证明。**
        //
        // 4.1 时这条测试叫 `tilde_fences_are_a_known_highlight_divergence`，
        // 断言的是**当时的错误事实**：`~~~` 里的 `# x` 本模块说不是标题、
        // `highlight` 说是。根因在 `highlight::scan::markdown_fence` 拿
        // `end.close.first()`（`` ` ``）去数连写，`~~~` 永远匹配不上。
        //
        // 现在 `End` 能同时登记 `` ``` `` 与 `~~~`，两边对同一份语料给出同一个
        // 答案。所以这条测试断言的**就是**「两者一致」，而不是「已知错误」——
        // 留一条描述错误的测试等于把 bug 当成规格。
        //
        // # 它怎么才会红
        //
        // ① 有人把 `~~~` 从 `CTX_MARKDOWN` 的结束串里去掉（高亮那一侧退回旧行为）；
        // ② 有人为了「与高亮一致」把本模块的 `is_fence` 里的 `~` 去掉
        //    （那是把一个真实的代码块当成标题树收进来）。
        let src = "~~~\n# 在波浪围栏里\n~~~\n# 在围栏外\n";
        // 本模块：只有第 4 行是标题。
        let ours: std::collections::BTreeSet<u64> =
            parse(src.as_bytes()).0.iter().map(|n| n.line).collect();
        assert_eq!(
            ours,
            [4u64].into_iter().collect(),
            "`~~~` 里的 `#` 不是标题，围栏外的才是"
        );
        // 高亮：只有第 4 行被涂成 Markup。
        let theirs = highlight_markup_lines(src);
        assert!(
            !theirs.contains(&2),
            "高亮层必须认 `~~~` 围栏（修复前它把第 2 行涂成了标题）"
        );
        assert!(theirs.contains(&4), "围栏外的 `#` 仍然是标题");
    }

    #[test]
    fn the_heading_rule_agrees_line_by_line_with_highlight_on_prose() {
        // 第二条对拍：**纯正文**（没有围栏）时，逐行问两边。
        // 这一条比上面那条更细 —— 它逐行断言，所以分歧会指出**具体哪一行**。
        let cases: &[(&str, bool)] = &[
            ("# T", true),
            ("## T", true),
            ("###### T", true),
            ("####### T", false),
            ("#tag", false),
            ("#", false),
            ("# ", true),
            ("   ## 三空格", true),
            ("    # 四空格", false),
            ("##\tTab", false),
            ("", false),
            ("# 中文标题", true),
            ("**不是标题**", false),
            ("- 列表", false),
            ("> 引用", false),
        ];
        for (line, want) in cases {
            let src = format!("{line}\n");
            let ours = !parse(src.as_bytes()).0.is_empty();
            assert_eq!(ours, *want, "`{line}` 的标题判定与预期不符");
            // 高亮侧：只有 `#` 打头的行才在「标题」这个概念的射程内。
            if line.trim_start_matches(' ').starts_with('#') {
                let theirs = highlight_markup_lines(&src).contains(&1);
                assert_eq!(
                    ours, theirs,
                    "`{line}`：大纲认为 {ours}、highlight 认为 {theirs}"
                );
            }
        }
    }

    #[test]
    fn indentation_is_one_step_per_level() {
        assert_eq!(row_indent(0, 1.0), 0);
        assert_eq!(row_indent(3, 1.0), INDENT_STEP * 3);
        assert_eq!(row_indent(3, 2.0), INDENT_STEP * 6);
        // 一屏里最深的缩进（绘制层用它决定整体留白）。
        let tree = Tree::from_bytes(b"# a\n### b\n", false);
        let rows = tree.rows(0, 10);
        assert_eq!(deepest_depth(&rows), 2);
        // `Node::indent()` 必须与 `depth` 同值（它是「缩进从哪来」的唯一入口）。
        for n in tree.nodes() {
            assert_eq!(n.indent(), n.depth, "`indent()` 与 `depth` 必须同值");
        }
        assert!(tree.node(0).is_some(), "按下标取得到第一个标题");
        assert!(tree.node(99).is_none(), "越界给 `None`（不 panic）");
        // `Rect::width` / `edges`：两个只给绘制层转换用的访问器。
        let r = Rect {
            left: 10,
            top: 20,
            right: 210,
            bottom: 40,
        };
        assert_eq!(r.width(), 200);
        assert_eq!(r.edges(), (10, 20, 210, 40), "`edges()` 的顺序是 (l, t, r, b)");
    }
}
