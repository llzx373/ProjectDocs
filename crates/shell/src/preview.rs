//! **批次 4.3（PLAN §6 / 4.3）**：Markdown **自绘预览**的纯逻辑 —— 块级解析、内联强调、
//! 分块视口与折行。
//!
//! # 一句话
//!
//! 把一段 Markdown 字节切成**块**（标题 / 段落 / 列表 / 代码块 / 表格），把段内的行内
//! 强调切成**带样式的片段**，再按「块 + 行」的坐标把**一屏能放下的那些行**摊成绘制指令。
//! **不碰 Win32、不碰 GDI、不认识 `HWND`** —— 绘制是 `view::draw_preview_panel` 的事。
//!
//! # 为什么不嵌 WebView（已定决策，理由照抄 PLAN §6）
//!
//! 守住**零 C 依赖**与 `T1 ≤ 60 ms` 的启动预算。代价是只能支持一个 Markdown 子集，
//! 且全部要自己画（见本文件「画什么、不画什么」那张表）。
//!
//! # 一、块级判据：**抄 `highlight` / `outline`，不造第三套**
//!
//! 这是本批次最容易分叉的地方 —— 三处各写一份「什么算标题 / 什么算围栏」，迟早会出现
//! 「左边大纲写着标题、右边预览画成段落、中间正文涂成第三种东西」。所以：
//!
//! | 结构 | 判据的**唯一来源** | 本模块怎么用 |
//! |---|---|---|
//! | 标题 | [`crate::outline::heading_level`] | **直接调**，不重写 |
//! | 代码围栏（开/关） | [`crate::outline::is_fence`] | **直接调**，且状态机与 [`crate::outline`] 的切行同一条（「任何围栏行翻转状态」）|
//! | 标题正文（剥标记） | [`crate::outline::heading_body`] / `strip_inline` | 预览要**保留**标记（它自己会画强调），所以只借 `heading_body` 的**边界**（`#` 串与空格、行尾闭合串） |
//! | 列表 / 表格 / 引用 / 分隔线 | [`Block`] 的 [`list_marker`] / [`is_table_row`] / [`quote_depth`] / [`is_rule`] | 这三条 `outline` 里**没有**（大纲只认标题），所以判据在本模块 —— 但对齐的是 `highlight::scan::scan_markup_prefix` 的**同一张表**，见下 |
//!
//! 对拍由两条测试钉住（都在本文件 `mod tests`）：
//!
//! - `the_block_kinds_agree_with_the_highlight_prefix_scanner`：拿一份语料，**同时**问本模块
//!   「这一行是什么块」与 `highlight::Engine`「这一行被涂成哪些样式」，断言
//!   「预览认为是代码块的行」⟺「高亮把整行涂成 `Style::Default` 且行内无任何标记」
//!   那类判据逐行一致；
//! - `heading_blocks_agree_with_the_outline_crate`：预览的标题块 ⟺ 大纲的节点，
//!   行号集合**逐个相等**（同一条语料，含 `~~~` 围栏、4 空格缩进、`#tag`）。
//!
//! # `~~~` 围栏：**用同一把尺子**
//!
//! 4.1 交付出过一次跨模块分叉（`highlight` 只认 `` ``` ``），已由 `18063ac` 修好。
//! 本模块的围栏判据就是 [`crate::outline::is_fence`]（认 `` ` `` 与 `~`），状态机也与
//! `outline::split_lines` 相同：**任何**围栏行翻转状态。于是「`` ``` `` 与 `~~~` 可以
//! 互相关闭」这条已知限制在三处是**同一条**（`highlight::scan::scan_inside_context_from`
//! 的注释里写着同一句话）—— 分叉只可能出现在「谁更严格」，这里刻意选「与它们一样」。
//!
//! # 二、画什么、不画什么（**先能看，后好看**）
//!
//! | 结构 | 首批做了吗 | 怎么画 |
//! |---|---|---|
//! | 标题 h1..h6 | **做** | 字号随层级递减（`h1 > h2 > … > h6`），真粗体（见下）|
//! | 段落 | **做** | 按视口宽度**软折行**，行间距比标题小 |
//! | 列表（无序 / 有序 / 任务框）| **做** | 符号 + 按缩进层级退格，`•` / `1.` / `☐`/`☑` |
//! | 代码块（围栏式）| **做** | 底框（与正文底不同一档）+ 等宽字体 + 横向裁切 |
//! | 表格 | **做** | 列对齐（`-:` / `:-:` / `:-` 三种）+ 表头下一条分隔线 |
//! | 引用块 | **做（当作缩进段落）** | 左侧一条竖线 + 缩进。它是段落的一种，成本几乎为零 |
//! | 分隔线 `---` | **做** | 一条 1 px 横线 |
//! | 行内强调 `**粗**` / `*斜*` / `***粗斜***` | **做** | `Style::Bold/Italic/BoldItalic`（复用 0.3）+ **真字体**（见下）|
//! | 行内代码 `` `x` `` | **做** | 等宽 + `Style::Markup` 色 |
//! | 链接 `[文字](地址)` | 画链接文字，保留地址用于导航 | 鼠标与 Tab/Enter 共用目标；不访问网络 |
//! | 图片 `![alt](src)` | 保留 alt，显示本地 PNG/JPEG | 有界后台解码；其它格式与失败显示可见降级 |
//! | HTML 块 / 脚注 / Setext 标题 / 引用里的列表 | **不做** | PLAN §9 待拍板项；Setext 与大纲的取舍一致（`---` 是分隔线）|
//! | 表格的列宽自适应 | **不做** | 首批用「等分 + 最小宽度」；真实表格的列宽要靠 GDI 度量，那是第二步 |
//!
//! # 三、真粗体：**做**，以及为什么这里可以、正文那里不行
//!
//! 0.3 的结论是「正文只有一支 `lfWeight=400`，所以强调靠颜色」。**预览不受那条约束**，
//! 理由三条：
//!
//! 1. **列宽不参与任何坐标换算**。正文的 `crates/text` 排版把「一列多少像素」变成
//!    光标位置、选区边界与命中测试的输入 —— 换一支略宽的字体会让那三处一起错位
//!    （`emphasis_draw` 的模块文档第 1 条）。预览里**没有光标、没有选区、没有命中**：
//!    它的坐标系是「块 + 行 + 折行后的段」，全部由本模块自己按**字符数 × 字宽**算，
//!    而字宽取自预览自己的字体度量 —— 一个自洽的闭环，不可能与正文分叉。
//! 2. **它是另一条绘制路径**。`draw_frame` 的正文循环一次都不会经过预览的字体
//!    （`Resources` 里那 4 支字体一个都不改；预览的三支在 `PreviewResources` 里）。
//! 3. **降级是显式的**：字体创建失败时回落到「只靠颜色」（0.3 的行为），并且
//!    [`crate::view`] 有一行 `eprintln`（`PDC_DEBUG_PREVIEW=1`）与一个计数器
//!    [`BOLD_FALLBACKS`] —— 于是「真粗体没生效」不会静默。
//!
//! 降级路径的三档（[`bold_mode`]）：
//!
//! | 档 | 条件 | 画出来 |
//! |---|---|---|
//! | `Glyph` | `FW_BOLD` 的 `HFONT` 建成了 | 真粗体字形 + `Style::Bold` 色 |
//! | `Colour` | 字体建失败 | 常规字形 + `Style::Bold` 色（= 0.3 的行为）|
//!
//! **为什么两档都给颜色**：颜色是唯一在**所有**档位都存在的载体，而字形只是**额外**的
//! 一档。若某档只给字形不给颜色，那一档的主题适配就会与另两档不同（`theme.rs` 的
//! 三色在 5 套主题下都验证过可分）。
//!
//! # 四、坐标：**同一套「显示行 ↔ 缓冲行」的思路，但换了一层单位**
//!
//! 4.2 的 [`crate::fold::Folds`] 解决的是「折叠让某些**缓冲行**看不见」。预览有同一类
//! 问题，单位却不同：预览里看得见的是**行**（一个块折行之后可能是 7 行），而块与行
//! 的对应关系由**折行**决定 —— 而折行依赖视口宽度（用户拉窗口就变）。
//!
//! 所以本模块刻意**不**复用 `Folds`（它的输入是标题节点，预览的输入是块），但照它的
//! 三条纪律做：
//!
//! | 4.2 的纪律 | 本模块的落点 |
//! |---|---|
//! | 前缀和 / 摊平只做一次，三处共读 | [`Flow`]：`offsets[i]` = 第 i 行在「块 + 段」流里的起点，二分定位 |
//! | 成本与**可见**部分成正比 | [`Flow::rows`] 只摊 `[top, top+h)` 那几行（`blocks_touched` 计量）|
//! | 坐标换算只有一处 | [`Flow::locate`] 是「屏幕第 k 行 → 哪个块的第几段」的**唯一**入口 |
//!
//! **不读全文**：预览的字节来源是 `Document::read_range`（已打开文档的片段树），
//! 而 [`crate::preview::read_blocks`] 只读「视口顶那一块之前的一小段回看窗口」+
//! 「一屏的块」—— 于是「1 MiB 的 Markdown 滚一屏读了多少字节」是一个**与文件大小
//! 无关**的数字（实测见提交正文，由 `--preview-probe` 打印）。
//!
//! # 五、铁律 2：**启动路径一次都不读**
//!
//! 与 4.1 的 [`crate::outline::OUTLINE_READS`] 同一条做法，本模块是**第六个**计数器：
//!
//! | 计数器 | 数的 |
//! |---|---|
//! | `filetree::FS_READS` | 树读了几个**目录** |
//! | `quickopen::FS_READS` | 清单扫了几个**目录** |
//! | `chain::FILE_READS` | 链式查询读了几个**文件** |
//! | `recent::RECENT_READS` | 读了几次最近列表 |
//! | `outline::OUTLINE_READS` | 大纲读了几次文件内容 |
//! | **`preview::PREVIEW_READS`** | **预览读了几段字节（`read_range` 的调用次数）** |
//!
//! 分开的理由与它们相同：合成一个会让「按过 `Ctrl+Shift+O` 之后再断言预览零读取」
//! 变成一句假话。可执行的断言见 `main::tests::the_startup_path_never_reads_anything_
//! for_the_preview`（它同时断言「打开真的发生了」与「计数器不是死的」）。
//!
//! 与大纲的**一个本质区别**：大纲按**文件路径**读（`outline::read_file` 读前 1 MiB），
//! 所以它显示的是**磁盘上的**内容；预览读的是 `Document`（片段树），所以它显示的是
//! **编辑器里正在编辑的**内容 —— 用户改了正文再看预览，看到的是改后的样子。这条取舍
//! 记在这里，因为它是「为什么预览不能复用 `outline::read_file`」的答案。

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

// ══════════════════════════════════════════════════════════════════════
// 1. 计数器与上界
// ══════════════════════════════════════════════════════════════════════

/// 本进程至今为**预览**读过几段字节（[`crate::preview::BlockSource::read`] 的调用次数）。
///
/// 见模块文档第五节。`pub(crate)`：`app` 的启动路径测试与 `--preview-probe` 都要读它。
pub(crate) static PREVIEW_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几段字节。单调递增 —— 测试断言它**前后两次的差**。
pub(crate) fn reads() -> u64 {
    PREVIEW_READS.load(Ordering::Relaxed)
}

/// **真粗体**字体创建失败的次数（降级到「只靠颜色」的次数）。
///
/// 见模块文档第三节的降级表。它由 `view::PreviewResources::new` 在 `CreateFontIndirectW`
/// 返回空句柄时加一 —— 于是「这台机器上看不到真粗体」是一个**可读的数**，而不是
/// 一句「可能是字体问题」。
pub(crate) static BOLD_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// 真粗体降级了几次（诊断 / 测试）。
pub(crate) fn bold_fallbacks() -> u64 {
    BOLD_FALLBACKS.load(Ordering::Relaxed)
}

/// 一次预览最多认多少个块。
///
/// 与大纲的 [`crate::outline::MAX_NODES`] 同一个量级（2000），但理由不同：大纲的上界是
/// 「标题树比正文还长就没意义」，预览的上界是**内存** —— 每块存一份行内片段表
/// （[`Block::inlines`]），一个 1 MiB 的 Markdown 大约 2 万个块，全存下来是十几 MB。
///
/// **撞到它不是「看不见后面的内容」**：预览只解析/只持有**视口附近的**块（见
/// [`Flow::rows`]），这个上界约束的是「一次解析窗口里最多多少块」。正常的一屏窗口
/// （64 KiB 回看 + 一屏的块）远小于它。
pub const MAX_BLOCKS: usize = 2000;

/// 一次读取的**窗口**上界：为了找到「视口顶那一块从哪开始」，最多往回看多少字节。
///
/// # 为什么需要回看
///
/// 预览的锚点是**缓冲行**（`Flow::top` 是一个块的行号区间里的行）。而「某一行是不是
/// 代码块里的内容」取决于**它上面**有没有一个未闭合的围栏 —— 那是**跨行状态**，与
/// `outline::split_lines` 的 `in_fence` 同一个理由。所以从视口顶往下解析时，必须
/// 先从顶行往回找「足够远的一个空行 / 围栏边界」，才能知道进入时的状态。
///
/// 64 KiB 与首屏的 `FIRST_SCREEN_BYTES` 同一个数：一个 64 KiB 的窗口里若还找不到
/// 一个空行或围栏边界，那段文字本来就已经不是一个「块」了（超长段落），那时从窗口
/// 起点开始解析、把它当作一个段落 —— 代价是「跨窗口的那一个块会被切成两个」，而它
/// 只在**一行 64 KiB 以上的单块**上发生（这个项目有单行 100 MB 的样本，但它不是
/// Markdown）。
pub const LOOKBACK_BYTES: u32 = 64 * 1024;

/// 一行最多扫多少字节（与 `outline::MAX_LINE` 同值）。
///
/// 超长行不该让块级解析在一条线上走完整个输入。4 KiB 之后的 `#` / `|` 绝不可能是
/// 行首结构（它们不在行首），所以截断是安全的。
pub const MAX_LINE: usize = 4 * 1024;

// ══════════════════════════════════════════════════════════════════════
// 2. 块的种类与判据
// ══════════════════════════════════════════════════════════════════════

/// 一个块**是什么**。
///
/// # 为什么「列表项」与「表格」各是一个变体，而不是「段落 + 属性」
///
/// 因为绘制层对它们的处理**完全不同**：列表要画符号、按缩进退格、且**不合并**相邻项
/// （`- a` 与 `- b` 是两块，不是一个段落的两行）；表格要按列对齐、画分隔线。把它们
/// 塞进「段落 + 一个 bool」会让绘制层的每个分支都要再判一次那个 bool —— 而那是
/// 「两套判据」的来源。
///
/// 反过来，**引用**刻意不是独立变体：它的绘制（左侧一条竖线 + 缩进）与段落只差一个
/// 缩进量，而「段落 + `quote: u8`」正好表达那件事。见 [`Block::quote`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 标题（`level` 是 1..=6）。
    Heading,
    /// 段落（含引用里的段落）。
    Paragraph,
    /// 列表项（无序 / 有序 / 任务框，见 [`ListMark`]）。
    ListItem,
    /// 代码块（围栏式，`~~~` 与 `` ``` `` 都算）。
    Code,
    /// 表格的**一行**（每个 `|` 之间是一格）。
    ///
    /// # 为什么一行一块，而不是整张表一块
    ///
    /// 因为虚拟化是按块摊的：一整张 500 行的表若是一个块，滚到表的中间就必须把
    /// 500 行全部解析出来。一行一块让「一屏 40 行」的成本与表的大小无关 —— 与
    /// `results::List::rows` 同一条纪律。
    TableRow,
    /// 分隔线（`---` / `***` / `___`）。
    Rule,
}

impl Kind {
    /// 这一块要不要**吃掉**后面的同类行（即「多行块」）。
    ///
    /// 只有代码块是：围栏里的每一行都属于**同一个**块（它要画一个整体的底框，
    /// 且里面的 `#` / `|` 都不是结构）。其余块都是一行一块 —— 段落也一行一块，
    /// 因为「折行」会让多行段落的行数依赖视口宽度，而**一行一块**让「块的行数」只
    /// 依赖内容（一行 = 一个自然行 + 折行数），虚拟化的前缀和因此不必随宽度重算。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_multi_line(self) -> bool {
        matches!(self, Kind::Code)
    }
}

/// 列表项的符号种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMark {
    /// 无序（`- ` / `* ` / `+ `）。
    Bullet,
    /// 有序（`1. ` / `1) `），带**文件里写的**那个数字。
    ///
    /// 存数字而不是「第几个」：Markdown 允许从任意数开始（`3. `），而用户看到
    /// 序号时读的就是那个数。重排（`1.` `1.` `1.` 全部显示成 1/2/3）是第二步的事。
    Ordered(u32),
    /// 任务框，带是否勾上。
    Task(bool),
}

/// 一个**列表项**的行首标记：符号占几个字节、是什么、缩进几档。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListPrefix {
    /// 行首到内容起点之间有多少字节（含符号与它后面的一个空格）。
    pub width: usize,
    /// 符号种类。
    pub mark: ListMark,
    /// 缩进层级（0 = 顶格）—— 由「标记之前的空格数 / 2」得出，见 [`list_marker`]。
    pub indent: u8,
}

impl ListPrefix {
    /// 画在行首的那个字符串（`•` / `1.` / `☐` / `☑`）。
    pub fn label(&self) -> String {
        match self.mark {
            ListMark::Bullet => "\u{2022}".to_string(), // •
            ListMark::Ordered(n) => format!("{n}."),
            ListMark::Task(false) => "\u{2610}".to_string(), // ☐
            ListMark::Task(true) => "\u{2611}".to_string(), // ☑
        }
    }
}

/// 一行的缩进（多少个前导空格）—— 最多数到 4（第 4 个的意义只是「超过容差」）。
///
/// 与 `outline::leading_spaces` 同一个判据，但**不共用**它（那个是私有的，且它服务的
/// 是「标题能不能 ≤3 空格」这一个问题）。这里要的是「缩进几档」，取值域不同。
fn leading_spaces(line: &[u8]) -> usize {
    line.iter().take_while(|b| **b == b' ').count()
}

/// 这一行的**列表标记**（`None` = 不是列表项）。
///
/// # 判据抄自 `highlight::scan::scan_markup_prefix` 的三支
///
/// | 写法 | 判据 | 出处（`scan.rs` 的同一条） |
/// |---|---|---|
/// | `- ` / `* ` / `+ ` | 符号后**必须**有空格（`-x` 不是列表）| `b'-' \| b'*' \| b'+'` 分支 |
/// | `- [ ]` / `- [x]` / `- [X]` | 符号 + 空格 + `[` + ` `/`x`/`X` + `]` | 同上，任务框 |
/// | `1. ` / `1) ` | ≤9 位数字 + `.`/`)` + **空格** | `b'0'..=b'9'` 分支 |
/// | `1.5` | **不是**列表（`.5` 后面没有空格）| 同上（`bytes[j+1] == b' '`）|
///
/// # 缩进
///
/// `indent = 前导空格 / 2`（最多 3 档：0 / 2 / 4 空格的 CommonMark 容差内）。用 `/2`
/// 而不是 `/4`：Markdown 的嵌套列表最常见的是 2 空格一档，而 4 空格一档在视觉上
/// 会一跳两格（看起来像跳了级）。
pub fn list_marker(line: &[u8]) -> Option<ListPrefix> {
    let lead = leading_spaces(line);
    // 4 个以上前导空格 = 缩进代码块（CommonMark），不是列表（`scan` 也不认）。
    if lead > 3 || lead >= line.len() {
        return None;
    }
    let indent = (lead / 2).min(3) as u8;
    let b = line[lead];
    // 无序（含任务框）。
    if b == b'-' || b == b'*' || b == b'+' {
        let j = lead + 1;
        if j >= line.len() || line[j] != b' ' {
            // `-x` 不是列表；`---` 是分隔线（由 [`is_rule`] 认）。
            return None;
        }
        let k = j + 1;
        // 任务框：`[ ]` / `[x]` / `[X]`。
        if k + 2 < line.len() && line[k] == b'[' && line[k + 2] == b']' {
            let c = line[k + 1];
            if c == b' ' || c == b'x' || c == b'X' {
                return Some(ListPrefix {
                    width: k + 3,
                    mark: ListMark::Task(c != b' '),
                    indent,
                });
            }
        }
        return Some(ListPrefix {
            width: j + 1,
            mark: ListMark::Bullet,
            indent,
        });
    }
    // 有序。
    if b.is_ascii_digit() {
        let mut j = lead;
        while j < line.len() && line[j].is_ascii_digit() && j - lead < 9 {
            j += 1;
        }
        if j + 1 < line.len() && (line[j] == b'.' || line[j] == b')') && line[j + 1] == b' ' {
            let n = std::str::from_utf8(&line[lead..j])
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            return Some(ListPrefix {
                width: j + 2,
                mark: ListMark::Ordered(n),
                indent,
            });
        }
    }
    None
}

/// 这一行是**分隔线**吗（`---` / `***` / `___`，整行同一字符、3 个以上）。
///
/// # 与 `scan_markup_prefix` 的对齐与**一处有意的分歧**
///
/// `scan` 的 `b'-' | b'*' | b'+'` 分支在「符号后没有空格」时看「整行是不是同一个
/// 字符、≥3 个」→ 涂成 Markup（分隔线）。本函数完全照它。
///
/// 它与 `outline` 的关系：`outline` **不认** Setext（`---` 在它那里只是一行普通
/// 文字），所以「`---` 是分隔线」这件事只在预览里被画成一条横线 —— 那不是分叉，
/// 大纲根本不画正文。`setext_is_not_a_heading_in_the_preview_either` 钉住「`---`
/// 不会把上一行变成 h2」。
pub fn is_rule(line: &[u8]) -> bool {
    let lead = leading_spaces(line);
    if lead > 3 || lead >= line.len() {
        return false;
    }
    let c = line[lead];
    if c != b'-' && c != b'*' && c != b'_' {
        return false;
    }
    // 整行（去掉尾随空格）都是同一个字符，且至少 3 个。
    let body = &line[lead..];
    let end = body
        .iter()
        .rposition(|b| *b != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    let body = &body[..end];
    body.len() >= 3 && body.iter().all(|b| *b == c)
}

/// 这一行是**表格行**吗（行首 ≤3 空格之后是 `|`）。
///
/// # 判据与 `scan_markup_prefix` 的 `b'|'` 分支对齐
///
/// 那一支的动作是「把这一行里**每个** `|` 涂成 Markup，其余按正文扫」—— 它认的表
/// 格行就是「行首是 `|` 的行」。这里用同一条：**行首（≤3 空格之后）是 `|`**。
///
/// 为什么不做「行里有 ≥2 个 `|` 就算表格」：那会把 `a | b` 这种正文（比如 C 的
/// 位或表达式、shell 的管道）判成表格，而 `scan` 也不会把它们涂成表格结构。
/// 代价是「没写行首 `|` 的表格」不认 —— 与 `scan` 一样。
pub fn is_table_row(line: &[u8]) -> bool {
    let lead = leading_spaces(line);
    lead <= 3 && lead < line.len() && line[lead] == b'|'
}

/// 表格的**对齐方式**（从分隔行 `| --- | :-: | ---: |` 里读出来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// 默认（左对齐）。
    Left,
    /// `:-:` 居中。
    Center,
    /// `---:` 右对齐。
    Right,
}

/// 一行是不是表格的**分隔行**（`| --- | :-: |`），是则给出每一列的对齐。
///
/// 判据：每一格（去掉空格后）都是「可选的 `:` + ≥1 个 `-` + 可选的 `:`」。
/// 一格都不合就返回 `None`（那是普通的表格行）。
pub fn table_delims(line: &[u8]) -> Option<Vec<Align>> {
    if !is_table_row(line) {
        return None;
    }
    let cells = split_cells(line);
    if cells.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(cells.len());
    for (start, end) in cells {
        let cell = &line[start..end];
        let cell = &cell[..cell
            .iter()
            .rposition(|b| *b != b' ')
            .map(|i| i + 1)
            .unwrap_or(0)];
        let cell = &cell[cell.iter().take_while(|b| **b == b' ').count()..];
        let left = cell.first() == Some(&b':');
        let right = cell.last() == Some(&b':');
        let dashes = &cell[usize::from(left)..cell.len().saturating_sub(usize::from(right))];
        if dashes.is_empty() || !dashes.iter().all(|b| *b == b'-') {
            return None;
        }
        out.push(match (left, right) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        });
    }
    Some(out)
}

/// 把一行表格切成格子的字节区间（不含两端的 `|`）。
///
/// `| a | b |` → `[(2,3), (6,7)]`（`a` 与 `b`）。行首那个 `|` 与行尾那个 `|` 不产生
/// 空格子；`\|` 是转义的竖线（Markdown 里表格内要写竖线必须转义）。
pub fn split_cells(line: &[u8]) -> Vec<(usize, usize)> {
    let lead = leading_spaces(line);
    let mut bounds = Vec::new();
    let mut i = lead;
    while i < line.len() {
        if line[i] == b'\\' {
            // 转义：跳过下一个字节（`\|` 不是分隔符）。
            i += 2;
            continue;
        }
        if line[i] == b'|' {
            bounds.push(i);
        }
        i += 1;
    }
    if bounds.len() < 2 {
        return Vec::new();
    }
    // 首尾的 `|` 之间的每一段是一格。
    let mut out = Vec::with_capacity(bounds.len() - 1);
    for w in bounds.windows(2) {
        out.push((w[0] + 1, w[1]));
    }
    out
}

/// 这一行的**引用层级**（`> ` / `> > ` …）。
///
/// `scan_markup_prefix` 的 `b'>'` 分支只标「`>` 与紧随的一个空格」，不处理嵌套 ——
/// 但嵌套的本意是「再缩进一层」，而预览本来就要缩进。所以这里数层级、按层缩进，
/// 与「画出来是什么样」一致（判据仍是「行首 ≤3 空格之后是 `>`」，与 `scan` 相同）。
pub fn quote_depth(line: &[u8]) -> u8 {
    // 前导 ≤3 空格是 CommonMark 的容差（与 `scan_markup_prefix` 相同）。
    let mut i = leading_spaces(line).min(3);
    let mut depth = 0u8;
    while i < line.len() && line[i] == b'>' {
        depth = depth.saturating_add(1);
        i += 1;
        // `>` 之后那一个空格属于标记。
        if i < line.len() && line[i] == b' ' {
            i += 1;
        }
    }
    depth
}

// ══════════════════════════════════════════════════════════════════════
// 3. 内联：强调与行内代码（复用 0.3 的 `Style::Bold/Italic/BoldItalic`）
// ══════════════════════════════════════════════════════════════════════

/// 一个块里的一段**行内文字**及其样式。
///
/// # 为什么是 `Style`（`highlight` 的那个枚举）而不是自己的一套
///
/// 因为 0.3 的三个强调样式**已经**在 5 套主题里各有一个颜色，而
/// `theme.syntax.get(style)` 是取色的唯一入口。自己造一套 `Bold/Italic` 就多一份
/// 「哪个主题色对应哪个强调」的映射 —— 那正是分叉。
///
/// 用到的四个值：`Style::Default`（正文）、`Style::Bold` / `Italic` / `BoldItalic`
/// （强调）、`Style::Markup`（行内代码 —— 与正文里 `` `x` `` 的高亮色一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inline {
    /// 起点（在这一块的**内容**字符串里的字节下标）。
    pub start: usize,
    /// 终点（不含）。
    pub end: usize,
    /// 颜色样式。
    pub style: InlineStyle,
    /// 本地或外部链接的原始目标；图片替代文字与正文为 `None`。
    pub target: Option<String>,
    /// 图片地址；链接与图片在类型上分开，点击图片不会走文档导航。
    pub image: Option<String>,
}

/// 行内样式（比 `highlight::Style` 窄 —— 预览只会产出这几种）。
///
/// # 为什么不直接用 `highlight::Style`
///
/// 因为它有 13 个值，而预览只画 5 种。用一个窄枚举让「预览能产出的样式」是
/// **类型上封死**的（绘制层不必处理 `Keyword` 这种不可能出现的值），而
/// [`InlineStyle::highlight`] 是那唯一的映射点（一行 `match`），两个方向的对应
/// 关系只有一处。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineStyle {
    /// 正文。
    Plain,
    /// 粗体（`**x**`）—— 有真字形时用它，没有时靠颜色。
    Bold,
    /// 斜体（`*x*`）。
    Italic,
    /// 粗斜体（`***x***`）。
    BoldItalic,
    /// 行内代码（`` `x` ``）—— 等宽 + `Markup` 色。
    Code,
    /// 链接文字（关键字色 + 下划线）。
    Link,
}

impl InlineStyle {
    /// 对应的 `highlight` 样式（`theme.syntax.get()` 的下标）。
    pub fn highlight(self) -> projectdocs_highlight::Style {
        use projectdocs_highlight::Style;
        match self {
            InlineStyle::Plain => Style::Default,
            InlineStyle::Bold => Style::Bold,
            InlineStyle::Italic => Style::Italic,
            InlineStyle::BoldItalic => Style::BoldItalic,
            InlineStyle::Code => Style::Markup,
            InlineStyle::Link => Style::Keyword,
        }
    }

    /// 要不要**真粗体字形**。
    ///
    /// 行内代码不要（等宽字体已经是另一支，它的字重与正文相同）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn wants_bold_glyph(self) -> bool {
        matches!(self, InlineStyle::Bold | InlineStyle::BoldItalic)
            || self.highlight().has_bold()
    }

    /// 要不要斜体字形。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn wants_italic_glyph(self) -> bool {
        self.highlight().has_italic()
    }
}

/// 一段行内文字（`inlines` 覆盖整个内容串；未覆盖的部分是 [`InlineStyle::Plain`]）。
///
/// # 为什么是「覆盖整个内容串」而不是「只给有样式的段」
///
/// 与 `view::body_segments` 同一条纪律：**首尾相接、无空隙**的段表让绘制层一次循环
/// 就能画完（不必「有样式的段之间补默认色」）。而「补空隙」正是那种漏一处就少画
/// 几个字的形状。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inlines {
    /// 段表（`start` 升序、首尾相接）。
    pub spans: Vec<Inline>,
}

impl Inlines {
    /// 空吗。
    ///
    /// 代码块的 `inlines` 恒空（围栏里没有 Markdown 标记）—— 绘制层用它判「要不要
    /// 退回默认色整行画」。当前绘制侧直接判 `spans.is_empty()`（同一件事的一个字段
    /// 访问），留着这个方法是为了让「代码块的段表是空的」这条契约有个名字。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}

/// 把一段 Markdown 行内文字**渲染**成「显示文字 + 覆盖它的样式段表」。
///
/// # 为什么返回一个**新的字符串**（而不是原文 + 段表）
///
/// 显示文字会去掉标记本身（`**` / `` ` `` / `\`）与链接地址，地址另存于 `Inline::target`。
/// 若段表建在原文上，段与段之间就会有「标记占着的那几个字节」的空隙 —— 绘制与折行都要按段取文字，
/// 空隙意味着「要不要画它」这个判断在每个调用点各写一次（第一版就是这样，被
/// `inlines_cover_the_whole_string_without_gaps` 抓到：`**a**b` 的段表从下标 2 开始，
/// 前两个字节是 `**`）。
///
/// 返回的字符串里**没有**标记，而段表**首尾相接、无空隙地覆盖它** —— 于是绘制层
/// 一次循环画完，折行按列宽切它，两者都不可能错位。
///
/// # 认什么
///
/// | 写法 | 结果 | 依据 |
/// |---|---|---|
/// | `**x**` | `Bold` | CommonMark（2 个 `*`）|
/// | `*x*` | `Italic` | 1 个 `*` |
/// | `***x***` | `BoldItalic` | 3 个 `*` |
/// | `` `x` `` | `Code`（内容**原样保留**，不画反引号）| 与 `outline::strip_inline` 同一取舍 |
/// | `\*` | 字面的 `*` | **还原转义**（与大纲相反，见下）|
/// | `[文字](地址)` | `文字` + 链接样式 | 地址保留在 `Inline::target`，供命中与打开使用 |
/// | 未闭合的 `**x` | 标记当**正文**画出来 | 见下 |
///
/// # 与 `highlight::scan_emphasis` 的关系：**同一套开/闭判据，但一个不同的选择**
///
/// 开/闭判据照抄那边（「开标记右边不能是空白」「闭合标记左边不能是空白」）——
/// 于是 `a * b * c` 里的两个 `*` 都不是标记，与正文高亮一致。
///
/// 有一处**有意不同**：正文高亮允许强调**跨行**（一个没闭合的 `**` 把后面整段染粗，
/// 见 `scan_emphasis` 的「未闭合时的降级」），而预览**不跨行** —— 一段里没闭合的
/// 标记按**字面**画出来（`**x` 就显示 `**x`）。理由：预览是**读**的界面，把后面
/// 整段染粗是「看起来坏了」；而正文高亮那样做是为了「用户正在打字时不要把光标后面
/// 的语法搞崩」，两者的取舍对象不同。`an_unclosed_marker_is_literal_in_the_preview`
/// 钉住它。
///
/// # 为什么这里**还原**转义（`\*` → `*`），而大纲不还原
///
/// 大纲的目标是「给侧栏一行字」，那里的 `\*` 显示成 `\*` 是无害的噪音；预览的目标是
/// 「看起来像渲染后的文档」，而 `\*` 在渲染结果里**就是** `*`。两边都在各自的目标
/// 下做对了 —— 这不是分叉，是两个不同的问题。
pub fn render_inline(text: &str) -> (String, Inlines) {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return (String::new(), Inlines::default());
    }
    let mut out = String::with_capacity(bytes.len());
    let mut spans: Vec<Inline> = Vec::new();
    // 当前这段的样式与起点（在 `out` 里的字节下标）。
    let mut cur_style = InlineStyle::Plain;
    let mut cur_start = 0usize;
    let mut i = 0usize;
    // 收尾当前段（若有内容）。**只在 `break` 之外用一次**，所以它不推进 `cur_start`
    // —— 那一次赋值没人读（编译器会警告「value assigned is never read」）。
    macro_rules! flush {
        () => {
            if out.len() > cur_start {
                push_span(&mut spans, cur_start, out.len(), cur_style);
            }
            cur_start = out.len();
        };
        (@keep) => {
            if out.len() > cur_start {
                push_span(&mut spans, cur_start, out.len(), cur_style);
            }
        };
    }
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            // 转义：丢掉 `\`，保留被转义的那个字节（它可能与 `\` 等宽不等 ——
            // 按 UTF-8 取一个完整字符）。
            let n = utf8_len(bytes[i + 1]);
            let end = (i + 1 + n).min(bytes.len());
            out.push_str(&text[i + 1..end]);
            i = end;
            continue;
        }
        if b == b'`' {
            let run = bytes[i..].iter().take_while(|c| **c == b'`').count();
            let after = i + run;
            if let Some(close) = find_tick_run(&text[after..], run) {
                // 行内代码：内容原样（代码里的 `\` 是字面，不还原）。
                flush!();
                cur_style = InlineStyle::Code;
                out.push_str(&text[after..after + close]);
                flush!();
                cur_style = InlineStyle::Plain;
                i = after + close + run;
                continue;
            }
            // 没有闭合：反引号是正文。
            out.push_str(&text[i..i + run]);
            i += run;
            continue;
        }
        if b == b'*' {
            let run = bytes[i..].iter().take_while(|c| **c == b'*').count();
            if let Some((inner_from, inner_to, style, next)) = star_span(text, i, run) {
                flush!();
                cur_style = style;
                out.push_str(&text[inner_from..inner_to]);
                flush!();
                cur_style = InlineStyle::Plain;
                i = next;
                continue;
            }
            // 不是标记：原样画出来（未闭合的 `**` 就是字面）。
            out.push_str(&text[i..i + run]);
            i += run;
            continue;
        }
        if b == b'[' {
            // 链接：显示文字并保留目标；图片另走下面的替代文字分支。
            if let Some((inner, target, next)) = link_text(text, i) {
                flush!(@keep);
                let (sub_text, sub) = render_inline(inner);
                let base = out.len();
                out.push_str(&sub_text);
                cur_start = out.len();
                for s in sub.spans {
                    let style = if target.is_some() && s.style == InlineStyle::Plain {
                        InlineStyle::Link
                    } else {
                        s.style
                    };
                    push_link_span(
                        &mut spans,
                        base + s.start,
                        base + s.end,
                        style,
                        target.map(str::to_string),
                    );
                }
                i = next;
                continue;
            }
            out.push('[');
            i += 1;
            continue;
        }
        if b == b'!' && bytes.get(i + 1) == Some(&b'[') {
            // 图片：保留 alt，并把地址交给有界后台图片任务。
            if let Some((inner, target, next)) = link_text(text, i + 1) {
                flush!(@keep);
                let (sub_text, sub) = render_inline(inner);
                let base = out.len();
                out.push_str(&sub_text);
                cur_start = out.len();
                for s in sub.spans {
                    push_image_span(
                        &mut spans,
                        base + s.start,
                        base + s.end,
                        s.style,
                        target.map(str::to_string),
                    );
                }
                i = next;
                continue;
            }
        }
        // 普通字符：整段复制（按字符走，避免切坏 UTF-8）。
        let n = utf8_len(b);
        let end = (i + n).min(bytes.len());
        out.push_str(&text[i..end]);
        i = end;
    }
    // 收尾当前段（若有内容）。
    //
    // # 为什么最后一句单独写、不用宏
    //
    // 宏里那句 `cur_start = out.len()` 在**最后一次**调用之后没人读 —— 编译器会报
    // 「value assigned to `cur_start` is never read」。最后这一段只 push、不推进起点，
    // 循环里那些调用仍然用宏（它们之后还要继续扫描）。
    if out.len() > cur_start {
        push_span(&mut spans, cur_start, out.len(), cur_style);
    }
    (out, Inlines { spans })
}

/// 从 `at`（一个 `[` 的下标）解析出链接/图片的**显示文字**与「整段之后」的下标。
///
/// `[文字](地址)` → `("文字", Some(地址), 整段之后)`；没有 `(` 时目标为 `None`；
/// 不是链接（没有闭合 `]`）→ `None`（那个 `[` 是正文）。
fn link_text(text: &str, at: usize) -> Option<(&str, Option<&str>, usize)> {
    let bytes = text.as_bytes();
    debug_assert_eq!(bytes.get(at), Some(&b'['));
    let mut depth = 0usize;
    let mut i = at;
    let mut close = None;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    let close = close?;
    let inner = &text[at + 1..close];
    let mut next = close + 1;
    let mut target = None;
    // 紧接着若是 `(`，把地址（含嵌套括号）吃掉。
    if bytes.get(next) == Some(&b'(') {
        let mut paren = 0usize;
        let mut j = next;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => j += 2,
                b'(' => {
                    paren += 1;
                    j += 1;
                }
                b')' => {
                    paren -= 1;
                    j += 1;
                    if paren == 0 {
                        target = Some(&text[next + 1..j - 1]);
                        next = j;
                        break;
                    }
                }
                _ => j += 1,
            }
        }
    }
    Some((inner, target, next))
}

/// 从 `at` 起的一段 `*` 能不能构成强调；能则给出 `(内容起, 内容止, 样式, 标记之后的下标)`。
///
/// 开/闭判据与 `highlight::scan_emphasis` 的 `emphasis_open_at` / `emphasis_is_close`
/// 同一套（见 [`render_inline`] 的文档）。
///
/// # 为什么找闭合是「扫每一个 `*` 串」而不是 `memchr`
///
/// 因为闭合的判据不是「下一个 `*`」，而是「一个**恰好 `run` 个**、且左边不是空白的
/// `*` 串」。`**a *b* c**` 里那个 1 连的 `*` 不是 `**` 的闭合 —— 扫串是表达这件事
/// 最直接的方式，而一段行内文字的字节数在几十到几百之间，不值得为它做跳表。
fn star_span(text: &str, at: usize, run: usize) -> Option<(usize, usize, InlineStyle, usize)> {
    let bytes = text.as_bytes();
    // 标记长度只能是 1..=3（`****` 以上不是强调，而是一行横线之类）。
    if run == 0 || run > 3 {
        return None;
    }
    let inner_from = at + run;
    // ① 开标记右边必须有内容、且不是空白，也不能还是 `*`（`****` 已由 run>3 挡掉）。
    match bytes.get(inner_from) {
        Some(c) if !c.is_ascii_whitespace() && *c != b'*' => {}
        _ => return None,
    }
    // ② 开标记左边不能紧贴字母/数字（`a*b` 是乘号；与 `scan_emphasis` 同一条）。
    if at > 0 && bytes[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    // ③ 找**恰好 run 个**连续 `*` 的闭合串。
    let mut j = inner_from;
    while j < bytes.len() {
        if bytes[j] != b'*' {
            // `*` 是 ASCII，按字节推进不会切坏 UTF-8。
            j += 1;
            continue;
        }
        let start = j;
        while j < bytes.len() && bytes[j] == b'*' {
            j += 1;
        }
        if j - start != run {
            continue;
        }
        // 闭合标记左边不能是空白、也不能就是开标记本身（空内容不算强调）。
        let closes = start > inner_from && !bytes[start - 1].is_ascii_whitespace();
        if !closes {
            continue;
        }
        let style = match run {
            1 => InlineStyle::Italic,
            2 => InlineStyle::Bold,
            _ => InlineStyle::BoldItalic,
        };
        return Some((inner_from, start, style, j));
    }
    None
}

/// 在 `text` 里找**恰好 `len` 个**连续反引号的起点（与 `outline::find_tick_run` 同一条）。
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

/// 追加一个有样式的段（空区间跳过；与上一段同色且相接时**合并**）。
fn push_span(out: &mut Vec<Inline>, from: usize, to: usize, style: InlineStyle) {
    if to <= from {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style && last.end == from {
            last.end = to;
            return;
        }
    }
    out.push(Inline {
        start: from,
        end: to,
        style,
        target: None,
        image: None,
    });
}

fn push_link_span(
    out: &mut Vec<Inline>,
    from: usize,
    to: usize,
    style: InlineStyle,
    target: Option<String>,
) {
    if to <= from {
        return;
    }
    out.push(Inline {
        start: from,
        end: to,
        style,
        target,
        image: None,
    });
}

fn push_image_span(
    out: &mut Vec<Inline>,
    from: usize,
    to: usize,
    style: InlineStyle,
    image: Option<String>,
) {
    if to <= from {
        return;
    }
    out.push(Inline {
        start: from,
        end: to,
        style,
        target: None,
        image,
    });
}

// ══════════════════════════════════════════════════════════════════════
// 4. 块
// ══════════════════════════════════════════════════════════════════════

/// 一个块。
///
/// # 坐标：**缓冲行**，0 基，含两端
///
/// 与 `outline::Node::line`（1 基）差一个，与 [`crate::fold::Unit`] 的 `head`/`last`
/// （0 基）相同。换算只有一处：[`blocks`] 在产出块时减 1。
///
/// 为什么本模块要 0 基：预览要**按缓冲行与正文对齐**（4.4 的滚动同步要拿
/// 「预览第几行」对「正文第几行」），而正文的坐标（`Viewport::top_line`）是 0 基。
/// 换算点越少越好 —— 于是这里与正文同口径，`outline` 那边的 1 基只活在它自己的
/// 模块里（它由 `app::outline_jump` 那一个 `saturating_sub(1)` 换出来）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// 种类。
    pub kind: Kind,
    /// 第一行（0 基，含）。
    pub first_line: u64,
    /// 最后一行（0 基，含）。代码块跨很多行；其余块都 `last == first`。
    pub last_line: u64,
    /// 标题层级（1..=6；非标题是 0）。
    pub level: u8,
    /// 引用层级（0 = 不在引用里）。
    pub quote: u8,
    /// 列表标记（`None` = 不是列表项）。
    pub list: Option<ListPrefix>,
    /// 代码块的语言名（`` ```rust `` → `"rust"`；`None` = 没写）。
    ///
    /// 首批**不按语言高亮代码块**（那是另一个 4.2 万行的引擎在这条路径上的第二次
    /// 接入），但把它存下来：① 绘制层可以在底框角上标一行小字，② 第二步接高亮时
    /// 不必再解析一次围栏行。
    pub lang: Option<String>,
    /// 内容（不带行首结构、不带围栏行、行尾的 `\r` 已剥）。
    ///
    /// - 标题：`# ` 之后、行尾闭合串之前；
    /// - 段落 / 列表项 / 表格行：行首结构之后；
    /// - 代码块：**每一行**用 `\n` 连接（原始字节，不剥任何东西）。
    pub content: String,
    /// 行内段表（代码块为空 —— 里面没有 Markdown 标记）。
    pub inlines: Inlines,
    /// 表格每一格的字节区间（相对 `content`；仅 `TableRow` 非空）。
    pub cells: Vec<(usize, usize)>,
    /// 表格这一行是不是分隔行（`| --- |`），是则这些是对齐（仅 `TableRow`）。
    pub aligns: Option<Vec<Align>>,
}

impl Block {
    /// 这个块要画几行（**未折行之前**的自然行数：段落 = 1，代码块 = 行数）。
    ///
    /// 折行之后的实际行数在 [`Flow`] 里算（它要知道视口宽度）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn natural_rows(&self) -> usize {
        match self.kind {
            // 尾随换行不产生一行（`"a\nb\n"` 是 2 行）。
            Kind::Code => self.content.lines().count().max(1),
            _ => 1,
        }
    }

    /// 标题的字号档（0 = h1 … 5 = h6；非标题是 0）。
    pub fn heading_scale(&self) -> u8 {
        self.level.saturating_sub(1).min(5)
    }
}

/// 把一段 Markdown 字节切成一串块。
///
/// # `first_line` 是**第一行在文档里的行号**（0 基）
///
/// 调用方给的字节往往是从某一行起的一段窗口（见 [`LOOKBACK_BYTES`]），本函数不认识
/// 「这在文档的第几行」—— 那是调用方的事。于是「窗口起点对齐到行首」是**调用方的
/// 契约**（`app::preview_window` 保证），而块的行号 = `first_line + 局部行号`。
///
/// # 状态机与 `outline::split_lines` **同一条**
///
/// 围栏的「开 / 关」是一行一行翻转的（[`crate::outline::is_fence`]），围栏里的每一行
/// 都是代码块的一部分。于是「围栏里的 `#` 不是标题」与本模块**不可能**分叉 ——
/// 用的是同一个谓词、同一种翻转。
///
/// # 上界
///
/// 认到 [`MAX_BLOCKS`] 就停（`truncated` 为真，见返回值）。那是一道防守：
/// 正常的一屏窗口远小于它。
pub fn blocks(bytes: &[u8], first_line: u64) -> (Vec<Block>, bool) {
    let mut out: Vec<Block> = Vec::new();
    let mut truncated = false;
    let mut line_no = first_line;
    let mut start = 0usize;
    // 当前代码块（`Some(起点块下标)` = 在围栏里）。
    let mut open_code: Option<usize> = None;
    while start <= bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| start + i)
            .unwrap_or(bytes.len());
        let mut line = &bytes[start..end];
        if let Some(s) = line.strip_suffix(b"\r") {
            line = s;
        }
        let at_end = end == bytes.len();
        // ── 围栏行：翻转状态，并且它是代码块的**边界行** ───────────────────
        if crate::outline::is_fence(line) {
            match open_code {
                // 关：`last_line` 就是这一行（关围栏行）。
                //
                // # 为什么把围栏行也包进块的范围
                //
                // 块的 `[first_line, last_line]` 是**块在文档里占的行范围**（含围栏行），
                // 而 `content` 只有里面的代码。两件事分开的理由：`Flow` 折行用的是
                // `content`（围栏行不占屏幕行），而 [`index_of_line`] / 4.4 的
                // 「缓冲行 → 块」用的是行范围（一个围栏行必须能找到它的块）。
                Some(idx) => {
                    out[idx].last_line = line_no;
                    open_code = None;
                }
                // 开：一块新代码块，第一行就是围栏行（它下面才是内容）。
                None => {
                    if out.len() >= MAX_BLOCKS {
                        truncated = true;
                        break;
                    }
                    let lang = fence_lang(line);
                    out.push(Block {
                        kind: Kind::Code,
                        first_line: line_no,
                        // 只有围栏行时是 0 行内容 —— `max(first)` 兜住。
                        last_line: line_no,
                        level: 0,
                        quote: 0,
                        list: None,
                        lang,
                        content: String::new(),
                        inlines: Inlines::default(),
                        cells: Vec::new(),
                        aligns: None,
                    });
                    open_code = Some(out.len() - 1);
                }
            }
            if at_end {
                break;
            }
            start = end + 1;
            line_no += 1;
            continue;
        }
        // ── 围栏里：整行是代码内容（**不做任何结构判断**）─────────────────
        if let Some(idx) = open_code {
            let text = line_content(line);
            let block = &mut out[idx];
            if !block.content.is_empty() {
                block.content.push('\n');
            }
            block.content.push_str(&text);
            block.last_line = line_no;
            if at_end {
                break;
            }
            start = end + 1;
            line_no += 1;
            continue;
        }
        // ── 空行：不产生块（它是块之间的分隔）─────────────────────────────
        if line.iter().all(|b| *b == b' ' || *b == b'\t') {
            if at_end {
                break;
            }
            start = end + 1;
            line_no += 1;
            continue;
        }
        if out.len() >= MAX_BLOCKS {
            truncated = true;
            break;
        }
        out.push(block_for_line(line, line_no));
        if at_end {
            break;
        }
        start = end + 1;
        line_no += 1;
    }
    (out, truncated)
}

/// 围栏行的语言名（`` ```rust `` → `rust`；`` ``` `` → `None`）。
fn fence_lang(line: &[u8]) -> Option<String> {
    let lead = leading_spaces(line);
    let fence = *line.get(lead)?;
    let run = line[lead..].iter().take_while(|b| **b == fence).count();
    let rest = &line[lead + run..];
    let rest = &rest[..rest
        .iter()
        .rposition(|b| *b != b' ' && *b != b'\t')
        .map(|i| i + 1)
        .unwrap_or(0)];
    let rest = &rest[rest.iter().take_while(|b| **b == b' ').count()..];
    if rest.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(rest).into_owned())
    }
}

/// 一行代码内容的文本（剥 `\r` 已由调用方做，这里只做 UTF-8 的有损解码）。
fn line_content(line: &[u8]) -> String {
    let line = &line[..line.len().min(MAX_LINE)];
    String::from_utf8_lossy(line).into_owned()
}

/// 把**一个非空、非围栏**的行变成块。
fn block_for_line(line: &[u8], line_no: u64) -> Block {
    let quote = quote_depth(line);
    // 判据作用在「剥掉引用前缀之后」的内容上 —— 与 `scan` 的顺序一致（它先看 `>`）。
    //
    // ⚠️ **没有引用时就是原行**（一个字节都不切）。第一版在这里无条件切掉 ≤3 个前导
    // 空格，于是 `    # 四空格`（4 空格 = 缩进代码块）被切掉 3 个之后，`heading_level`
    // 看到的 ` # 四空格` 只剩 1 个前导空格 → 判成标题，与大纲分叉。
    // 那条对拍测试（`heading_blocks_agree_with_the_outline_crate`）当场就红了。
    let after_quote = if quote == 0 {
        line
    } else {
        // 跳过每一个 `>` 与紧随的一个空格。
        let mut i = leading_spaces(line).min(3);
        while i < line.len() && line[i] == b'>' {
            i += 1;
            if i < line.len() && line[i] == b' ' {
                i += 1;
            }
        }
        &line[i..]
    };
    // ① 标题。
    //
    // # 判据用的是**原行**，不是剥了 `>` 之后的内容 —— 这是与大纲对齐的一次修正
    //
    // `outline::parse` 把 `heading_level` 作用在**整行**上，于是 `> ## 标题` 在它那里
    // **不是**标题（行首是 `>`）。第一版让预览在剥掉 `>` 之后判，于是那一行在预览里
    // 成了标题、在大纲里不是 —— 对拍测试 `heading_blocks_agree_with_the_outline_crate`
    // 当场报出「预览 {0,7,9,13,14} vs 大纲 {0,7,9,13}」。
    //
    // 正确的取舍是**跟着大纲**：两边对「哪些行是标题」必须给出同一个集合（否则大纲
    // 侧栏少一节、预览多一个标题）。代价是「引用里的标题」在预览里画成普通段落 ——
    // 那是**大纲与高亮共同的**判定（`scan_markup_prefix` 的 `>` 分支先命中，不会再
    // 看 `#`），所以它不是预览的缺陷。
    if let Some(level) = crate::outline::heading_level(line) {
        let raw = heading_text(line);
        let (text, inlines) = render_inline(&raw);
        return Block {
            kind: Kind::Heading,
            first_line: line_no,
            last_line: line_no,
            level,
            quote,
            list: None,
            lang: None,
            content: text,
            inlines,
            cells: Vec::new(),
            aligns: None,
        };
    }
    // ② 分隔线（`---` / `***` / `___`）。
    if is_rule(after_quote) {
        return Block {
            kind: Kind::Rule,
            first_line: line_no,
            last_line: line_no,
            level: 0,
            quote,
            list: None,
            lang: None,
            content: String::new(),
            inlines: Inlines::default(),
            cells: Vec::new(),
            aligns: None,
        };
    }
    // ③ 表格行（含分隔行）。
    if is_table_row(after_quote) {
        let aligns = table_delims(after_quote);
        let cells = split_cells(after_quote);
        // 分隔行不画文字（它画一条线），但**要有一个块** —— 它是表头与表体的
        // 分界，绘制层靠它决定「在它上面那条线画粗」。于是它的 `content` 留空。
        let (content, inlines) = match aligns {
            Some(_) => (String::new(), Inlines::default()),
            None => {
                let raw = String::from_utf8_lossy(after_quote).into_owned();
                let (text, inl) = render_inline(&raw);
                // ⚠️ 表格的格子区间是**相对原行**算的（`split_cells` 作用在
                // `after_quote` 上），而 `content` 现在是**渲染后**的文字（标记已被
                // 剥掉，长度可能不同）。所以带行内标记的单元格，区间会错位。
                //
                // 首批的取舍：**表格格内的行内标记不渲染**（`content` 保持原样），
                // 于是 `cells` 的区间一定对得上。理由：表格是「对齐」优先的结构，
                // 一个单元格里的 `**粗**` 少见到可以不支持，而错位会让整列偏。
                // 这一条写在模块文档「不做什么」里。
                let _ = (text, inl);
                (raw, Inlines::default())
            }
        };
        return Block {
            kind: Kind::TableRow,
            first_line: line_no,
            last_line: line_no,
            level: 0,
            quote,
            list: None,
            lang: None,
            content,
            inlines,
            cells: if aligns.is_some() { Vec::new() } else { cells },
            aligns,
        };
    }
    // ④ 列表项。
    if let Some(list) = list_marker(after_quote) {
        // 标记之后那一个空格不属于内容（`width` 与 `scan_markup_prefix` 的返回值同口径，
        // 它把「符号 + 一个空格」都算进前缀；任务框则是「符号 + 空格 + `[x]`」）。
        let body = after_quote.get(list.width..).unwrap_or(&[]);
        let skip = body.iter().take_while(|b| **b == b' ').count();
        let body = &body[skip..];
        let raw = String::from_utf8_lossy(&body[..body.len().min(MAX_LINE)]).into_owned();
        let (content, inlines) = render_inline(&raw);
        return Block {
            kind: Kind::ListItem,
            first_line: line_no,
            last_line: line_no,
            level: 0,
            quote,
            list: Some(list),
            lang: None,
            content,
            inlines,
            cells: Vec::new(),
            aligns: None,
        };
    }
    // ⑤ 段落。
    let body = &after_quote[..after_quote.len().min(MAX_LINE)];
    let raw = String::from_utf8_lossy(body).into_owned();
    let (content, inlines) = render_inline(&raw);
    Block {
        kind: Kind::Paragraph,
        first_line: line_no,
        last_line: line_no,
        level: 0,
        quote,
        list: None,
        lang: None,
        content,
        inlines,
        cells: Vec::new(),
        aligns: None,
    }
}

/// 标题的正文（剥 `#` 串与空格、剥行尾闭合串），**保留行内标记**。
///
/// # 为什么不用 `outline::heading_body`
///
/// 那个函数做了同样的事，但它是私有的（`fn` 而非 `pub fn`），且它的**消费者**是
/// `strip_inline` —— 剥完标记给侧栏显示。预览要的是「同样的边界、但标记留着」，
/// 于是这里复制那一段边界逻辑（20 行），而不是让 `outline` 多一个公开面
/// 只为一个人服务（与 `theme.rs` 里「不把 `UiColours` 放进 `highlight`」同一条理由：
/// 「唯一的消费者」旁边才是它该在的地方）。
///
/// 边界逐条与 `heading_body` 相同，由 `the_heading_text_matches_the_outline_crate`
/// 对拍（同一条语料，两边都剥完标记之后必须相等）。
fn heading_text(line: &[u8]) -> String {
    let lead = leading_spaces(line);
    let mut j = lead;
    while j < line.len() && line[j] == b'#' {
        j += 1;
    }
    if j < line.len() && line[j] == b' ' {
        j += 1;
    }
    let mut body = &line[j.min(line.len())..];
    let trimmed = body
        .iter()
        .rposition(|b| *b != b' ' && *b != b'\t')
        .map(|i| i + 1)
        .unwrap_or(0);
    body = &body[..trimmed];
    // 行尾闭合串：被空格隔开的一串 `#` 且到行尾。
    let hashes = body.iter().rev().take_while(|b| **b == b'#').count();
    if hashes > 0 && hashes < body.len() && body[body.len() - hashes - 1] == b' ' {
        body = &body[..body.len() - hashes];
    }
    // 闭合串前面那个空格也去掉；前导空格同样去掉。
    let body = &body[..body
        .iter()
        .rposition(|b| *b != b' ' && *b != b'\t')
        .map(|i| i + 1)
        .unwrap_or(0)];
    let begin = body.iter().take_while(|b| **b == b' ').count();
    String::from_utf8_lossy(&body[begin..]).into_owned()
}

// ══════════════════════════════════════════════════════════════════════
// 5. 折行与流（虚拟化的核心）
// ══════════════════════════════════════════════════════════════════════

/// 一个块在屏幕上摊出来的一行（折行之后）。
///
/// # 为什么它带 `block` 下标而不是「块本身」
///
/// 因为一屏的块是**借来的**（`Flow` 持有一份解析结果，`rows` 只读它）。带下标让
/// 绘制层「按行取块」是一处索引，而不是把块复制进每一行 —— 一个 40 行的代码块会
/// 变成 40 份 `Block` 的复制（每份含一个 `String`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// 这一行属于第几个块（`Flow::blocks` 的下标）。
    pub block: usize,
    /// 是这个块摊出来的第几行（0 基）。
    pub sub: usize,
    /// 这一段在块内容里的字节区间。
    ///
    /// 段落 / 列表 / 标题：折行之后的那一段；代码块：`sub` 那一整行（不折）。
    /// 表格行：整行的 `content`（表格**不折行** —— 它的列宽是算出来的，折行会让
    /// 表格与它的分隔线错位）。
    pub start: usize,
    /// 区间终点（不含）。
    pub end: usize,
    /// 这一行在屏幕上的**缩进档数**（引用 + 列表 + 代码块各自贡献）。
    pub indent: u8,
}

/// 一屏的折行结果 + 定位。
///
/// # 与 `fold::Plane` / `fold::Window` 的关系（**同一套思路，不同单位**）
///
/// | | `fold::Window` | [`Flow`] |
/// |---|---|---|
/// | 「可见」的单位 | 缓冲行 | **折行后的行** |
/// | 一个单元占几行 | 固定 1 行（折叠块只留折叠头）| 由折行算出来（宽度相关）|
/// | 重建成本 | O(标题数) | O(一屏的块 × 其行数) |
///
/// 「一个单元占几行与宽度有关」是本层与 `fold` 的**本质区别**，也是它不能复用
/// `Folds` 的原因：`Folds` 的前提是「行的集合由文档决定」，而预览的行集合由**窗口
/// 宽度**决定。硬塞进 `Folds` 会让「拉窗口」变成「重建映射」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flow {
    /// 这段解析结果里的块（只含**视口附近**的那些，见 [`Flow::rows`]）。
    pub blocks: Vec<Block>,
    /// 这一屏（以及为定位而多摊的几行）的折行结果。
    pub rows: Vec<Row>,
    /// 这些行之前还有多少行（文档里的总行号起点）。
    pub top: u64,
    /// 文档一共折出多少行（已知时给精确值；只解析了附近时它是**下界**）。
    ///
    /// 绘制层用它画滚动条；`None` 表示「不知道」（那时不画滚动条）。
    pub total: Option<u64>,
    /// 这段 `rows` 覆盖的第 `first` 行起 —— 与 `fold::Window::first` 同一个语义。
    pub first_line: u64,
}

impl Flow {
    /// 空流。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 屏幕第 `k` 行（相对本流）是哪个块的哪一段（越界给最后一行）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn row(&self, k: usize) -> Option<&Row> {
        self.rows.get(k)
    }
}

/// 折行一节：给一行文字、可用**列数**，返回每一段的字节区间。
///
/// # 为什么按「列」而不是按像素
///
/// 因为 `crates/text::layout::measure_columns` 已经定义了「一个汉字 2 列、Tab 到
/// 下一个制表位」这套宽度，而预览的绘制层按「列 × 预览字宽」放字。于是折行与绘制
/// **共用同一套宽度规则** —— 一次测量，一个答案。
///
/// # 折行规则（首批，刻意简单）
///
/// ① 先按**字符**贪心：够 `cols` 列就断；
/// ② 断点优先落在**空白**上（`break_at` 回调给出「这一段的最后一个空白之后」）；
/// ③ 一个字都放不下时**硬断一个字符**（否则 `cols == 0` 会死循环）；
/// ④ 中英混排按 `measure_columns` 的列数累加（汉字 2 列，不会断成半个）。
///
/// **不做**：连字符断词、CJK 禁则（行首不能是 `，`）、双向文字。
pub fn wrap(text: &str, cols: u32, out: &mut Vec<(usize, usize)>) {
    out.clear();
    if text.is_empty() {
        out.push((0, 0));
        return;
    }
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while from < bytes.len() {
        let mut end = from;
        let mut col = 0u32;
        let mut last_space = None;
        while end < bytes.len() {
            // 一个字符的字节长度（按 UTF-8 的续字节数）。
            let ch_len = utf8_len(bytes[end]);
            let next = (end + ch_len).min(bytes.len());
            let piece = &text[end..next];
            let w = projectdocs_text::layout::measure_columns(piece.as_bytes(), u32::MAX);
            if col + w > cols && end > from {
                break;
            }
            if piece == " " {
                last_space = Some(next);
            }
            col += w.max(1);
            end = next;
        }
        if end >= bytes.len() {
            out.push((from, bytes.len()));
            break;
        }
        // 优先在最后一个空格之后断（且不能断在 `from` 本身）。
        let cut = match last_space {
            Some(p) if p > from && p < end => p,
            _ => end,
        };
        out.push((from, cut));
        from = cut;
    }
    if out.is_empty() {
        out.push((0, 0));
    }
}

/// 一个 UTF-8 字符占几个字节（按首字节的续字节数；非法首字节当 1）。
fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else if b >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

/// 一个块要摊几行（折行之后），以及在 `cols` 列下的那些区间。
///
/// 产出的 [`Row::block`] 是 `usize::MAX`（未知）：由调用方（[`flow`]）填真正下标。
/// 分两步的理由：折行不需要知道「自己是第几个块」，而把它传进来会让本函数多一个
/// 只为 `flow` 服务的参数。
///
/// # 表格**不折行**
///
/// 表格的每一格按列对齐，折行会让「第 2 行的第 1 格」与「分隔线的第 1 格」错位 ——
/// 而表格的意义全在对齐上。超出宽度的部分由绘制层**裁掉**（与正文的超长行同一个
/// 做法）。
fn block_rows(block: &Block, cols: u32, out: &mut Vec<Row>) {
    // 引用每层退 1 档；列表按它自己的缩进。
    let base_indent = block
        .quote
        .saturating_add(block.list.map(|l| l.indent).unwrap_or(0));
    match block.kind {
        Kind::Code => {
            // 代码块：每一行就是一行（**不折**，超出裁掉）。缩进由绘制层加
            // （它按「代码块统一退 1 档」画底框，见 `view::draw_preview_panel`）。
            let content = block.content.as_str();
            let mut start = 0usize;
            loop {
                let end = content[start..]
                    .find('\n')
                    .map(|p| start + p)
                    .unwrap_or(content.len());
                out.push(Row {
                    block: usize::MAX,
                    sub: out.len(),
                    start,
                    end,
                    indent: base_indent,
                });
                if end >= content.len() {
                    break;
                }
                start = end + 1;
            }
        }
        Kind::TableRow | Kind::Rule => {
            // 表格与分隔线不折行。
            out.push(Row {
                block: usize::MAX,
                sub: 0,
                start: 0,
                end: block.content.len(),
                indent: base_indent,
            });
        }
        _ => {
            // 标题 / 段落 / 列表：软折行。
            //
            // 列表项的续行多缩进两列：否则 `• 一行很长的话` 折到第二行时会顶格，
            // 用户看不出它还是同一项。
            let cont = if block.list.is_some() { 2 } else { 0 };
            let mut tmp = Vec::new();
            wrap(&block.content, cols.saturating_sub(u32::from(cont)), &mut tmp);
            for (sub, (s, e)) in tmp.into_iter().enumerate() {
                out.push(Row {
                    block: usize::MAX,
                    sub,
                    start: s,
                    end: e,
                    indent: base_indent.saturating_add(if sub > 0 { cont } else { 0 }),
                });
            }
        }
    }
}

/// 把一批块摊成行，并只保留 `[first, first + want)` 这个窗口。
///
/// # 虚拟化的落点（两遍）
///
/// `first` 是**折行之后的行号**（不是块下标，也不是缓冲行）。本函数分两遍：
///
/// 1. **定位**：从第一个块起累加每块的行数，直到跨过 `first`。这一遍**必须**折行
///    （行数依赖宽度），但它只在「`first` 之前的块」上跑；
/// 2. **摊窗口**：从跨过 `first` 的那个块开始，只折 `want` 行需要的块。
///
/// 于是「滚一屏的折行成本」= 「窗口之前的块」+「窗口里的块」。前者由调用方压到
/// 一小段（`app::preview_window` 只把「视口顶那一块起的一屏块」交给本函数，见
/// 那里的 `LOOKBACK_BYTES` 与块行号回看）—— 这就是「大文档滚动不吃全文」的落点：
/// 本函数**从不**看 `blocks.len()` 之外的任何东西，而 `blocks` 本身就只有一屏。
///
/// 返回的 [`Flow::blocks`] 是 `blocks` 的克隆（一屏的块，每块几十字节到几 KB）。
/// 克隆的理由：`Flow` 要活到绘制那一刻，而调用方手里那份 `Vec<Block>` 是临时的。
/// 一屏的块总量（实测 1 MiB 文档滚一屏约 4–8 KB）远小于「一次 `read_range` 的 64 KiB」。
pub fn flow(
    blocks: &[Block],
    cols: u32,
    first: u64,
    want: usize,
    total: Option<u64>,
) -> Flow {
    let want = want.max(1);
    let mut rows: Vec<Row> = Vec::with_capacity(want);
    let mut scratch: Vec<Row> = Vec::new();
    let mut line = 0u64;
    let mut started = false;
    for (i, block) in blocks.iter().enumerate() {
        scratch.clear();
        block_rows(block, cols, &mut scratch);
        let n = scratch.len() as u64;
        if !started && line + n <= first {
            line += n;
            continue;
        }
        started = true;
        for mut row in scratch.drain(..) {
            let at = line;
            line += 1;
            if at < first {
                continue;
            }
            if rows.len() >= want {
                return Flow {
                    blocks: blocks.to_vec(),
                    rows,
                    top: first,
                    total,
                    first_line: first,
                };
            }
            row.block = i;
            rows.push(row);
        }
    }
    Flow {
        blocks: blocks.to_vec(),
        rows,
        top: first,
        total,
        first_line: first,
    }
}

/// 一共折出多少行（诊断 / 滚动条；**只在 `--preview-probe` 与小语料上调用**）。
///
/// # 为什么它单独一个函数
///
/// 因为它**要走完全部块**（折行每一块）。生产路径不用它 —— 预览不画滚动条
/// （没有滚动条的预览不影响「能不能看上内容」，而它是第二批的事）。它的消费者是
/// 探针与单测：探针报「1 MiB 文档一共多少行」让人看得出上界；单测用它断言
/// 「`flow` 的窗口与全量摊平的结果一致」。
#[cfg_attr(not(test), allow(dead_code))]
pub fn total_rows(blocks: &[Block], cols: u32) -> u64 {
    let mut scratch: Vec<Row> = Vec::new();
    let mut n = 0u64;
    for block in blocks {
        scratch.clear();
        block_rows(block, cols, &mut scratch);
        n += scratch.len() as u64;
    }
    n
}

/// 一个块的第一行（缓冲行）→ 它在**折行流**里的行号（需要宽度）。
///
/// # 为什么需要它（4.4 的地基）
///
/// 滚动同步要回答「正文在第 N 行，预览该滚到第几行」。而预览的行号 = 它前面**所有
/// 块**摊出来的行数之和 —— 那依赖宽度，所以不能预先算一张表（拉窗口就失效）。
///
/// 本函数用「前面那些块的块行号区间 + 宽度」现算：每块的自然行数由内容决定
/// （代码块 = 行数，其余 = 1），而**折行数**只能靠 [`block_rows`] 算。所以它是
/// O(前面的块数 × 它们的折行成本) —— 对一屏的窗口（几十块）是微不足道的。
///
/// 它在**本批次只被 4.4 的接口占位**用（当前没有调用者）：把「从缓冲行找折行号」
/// 这件事的**唯一实现**先放在这里，4.4 接的时候不必再写一遍。
#[cfg_attr(not(test), allow(dead_code))]
pub fn flow_line_of_buffer_line(blocks: &[Block], cols: u32, buffer_line: u64) -> u64 {
    let mut line = 0u64;
    let mut scratch: Vec<Row> = Vec::new();
    for block in blocks {
        if block.first_line > buffer_line {
            break;
        }
        scratch.clear();
        block_rows(block, cols, &mut scratch);
        // 目标在**这一块内部**：它在块里的第几行由「缓冲行 − 块首行」给出，再折行。
        if buffer_line <= block.last_line {
            let inner = (buffer_line - block.first_line) as usize;
            if block.kind == Kind::Code {
                return line + inner as u64;
            }
            // 非代码块：一行内容折成 `scratch.len()` 行 —— 目标就是这一段折行的
            // 第一行（预览不区分「段内的第几个屏幕行」，那是 4.4 的细化）。
            return line;
        }
        line += scratch.len() as u64;
    }
    line
}

/// 找「包含缓冲行 `line` 的块」在块表里的下标（二分）。
///
/// # 为什么它是二分
///
/// 块按行号升序且互不相交（[`blocks`] 的产出保证：每块 `first_line ≥ 上一块
/// last_line + 1`）。于是「最后一个 `first_line ≤ line` 的块」是一次
/// `partition_point` —— 与 `Folds::disp` 用的同一个原语。
///
/// 返回 `None` = `line` 在所有块之前。
#[cfg_attr(not(test), allow(dead_code))]
pub fn index_of_line(blocks: &[Block], line: u64) -> Option<usize> {
    let i = blocks.partition_point(|b| b.first_line <= line);
    i.checked_sub(1)
}

/// **批次 4.4**：算「窗口之前有多少行」时用的折行列数（一个保守的固定值）。
///
/// # 为什么这里可以是一个常量，而流本身必须用真实列数
///
/// 它只服务一个**上界**：`窗口之前那一小段` 摊出多少行。回看窗口里住的几乎全是
/// 「正文行 + 空行」（`safe_start` 选的起点不是空行就是围栏行），那种行不折行 ——
/// 用一个偏**小**的列数（80）只会让估出来的行数偏**大**，而偏大的后果是「正文滚到
/// 同一处时预览的同步目标比实际位置略靠下」，由 [`clamp_to_anchor`] 与「预览到顶
/// 就停」两处兜住。**真正的流**（`flow`）用的是面板的真实列数，那一条没有变。
///
/// 用一个**固定**值（而不是把面板宽度穿到 `window_from` 里）换来的是：
/// `window_from` 的签名不变，于是「回看段与流用同一把尺子」这件事不是靠参数传递
/// 保证的，而是靠「回看段里几乎没有可折行的行」这个事实。
pub const SYNC_COLS: u32 = 80;

/// **批次 4.4**：块 `block` 之前的块一共摊出多少行（折行之后）。
///
/// 这是 [`sync_target`] 的一半算术，也是「为什么同步不读全文」的**证据点之一**：
/// 它只看 `blocks` 这个切片与 `cols`，**没有第三个参数** —— 没有 `Document`、
/// 没有 `BlockSource`、没有文件长度。
///
/// # 为什么它可以只从 `block` 起数
///
/// `blocks` 是 [`window_from`] 交来的一屏窗口，而窗口的**第一块就是窗口首行所属的
/// 那一块**（`window_from` 的回看起点落在它的行首）。所以 `block` 之前那些块的行数
/// 加上「首行之前还有多少行」（[`Window::rows_before_window`]）就是它在**整份预览流**
/// 里的位置 —— 于是同步永远不必看见窗口之前的内容。
///
/// # 成本上界
///
/// 一屏窗口最多 [`MAX_BLOCKS`] 块，而 `block` 之前的块最多 `block` 个。生产路径上
/// `block` 是个位数（`sync_target` 只从窗口首块起数到视口顶所在的那一块，两者相距
/// 一屏正文宽度的字节）。
///
/// 它不单独出现在生产路径上（`sync_target` 把「从首块数到目标块」直接写进了自己的
/// `flow_line_of_buffer_line` 调用里），但它是那一半算术的**可断言形式** ——
/// `rows_before_is_the_same_sum_flow_line_computes` 用它钉住「两个函数是同一个和」。
#[cfg_attr(not(test), allow(dead_code))]
pub fn rows_before(blocks: &[Block], cols: u32, block: usize) -> u64 {
    let mut line = 0u64;
    let mut scratch: Vec<Row> = Vec::new();
    for b in blocks.iter().take(block) {
        scratch.clear();
        block_rows(b, cols, &mut scratch);
        line += scratch.len() as u64;
    }
    line
}

/// **批次 4.4**：正文视口顶的缓冲行 → 预览该滚到「流里的第几行」（单向同步的落点）。
///
/// # 映射链（三级，每一级都只有一个实现）
///
/// ```text
/// Viewport::top_line      （正文：缓冲行，0 基；4.2 起它是**显示行顶行对应的缓冲行**）
///   │  ← index_of_line：二分找「哪一块盖住了它」（块表只有一屏大）
///   ▼
/// Block（块表下标）+ 块内行号
///   │  ← rows_before：该块之前的块摊了多少行 + 窗口首行之前还有多少行
///   ▼
/// 预览流位置（折行行号，0 基）—— 写进 PreviewState::scroll
/// ```
///
/// # 为什么是「块的顶」而不是「块内某个屏幕行」
///
/// 非代码块在流里只占**一个**自然行（段落靠折行占多行，但那些行没有缓冲行可以对应：
/// 一段 40 行的文字只有**一个**缓冲行）。把视口顶定到块的顶，等于说「正文这一行所属
/// 的那个块，从预览的顶上开始显示」—— 这是这个映射能给出的、**唯一**不撒谎的位置。
/// 代码块是唯一的例外（它有「块内第几行」这个真实坐标），由 [`flow_line_of_buffer_line`]
/// 补上，于是「在一个 500 行的代码块里滚」预览也跟着逐行走。
///
/// # 它为什么不是「重排整个流」
///
/// 因为 `blocks` 只有一屏。这一点不是本函数的性质，是 [`window_from`] 的性质 ——
/// 本函数拿不到 `blocks` 之外的任何东西（签名里没有 `Document`），所以「同步」这件
/// 事在类型上就**不可能**变成「读全文」。
///
/// # `rows_before_window` 是下界时怎么办
///
/// 调用方只在它**精确**时用它（`Window::anchor_exact`），不精确时退回原来的
/// 「靠上一帧的流」那条路 —— 猜一个会让预览跳到错误的位置。
pub fn sync_target(
    blocks: &[Block],
    cols: u32,
    rows_before_window: u64,
    top_line: u64,
) -> u64 {
    match index_of_line(blocks, top_line) {
        // 目标在窗口首块之前 / 块表为空：给窗口首块的位置（不往回退）。
        None => rows_before_window,
        Some(i) => {
            // 空行不属于任何块，「视口顶停在两个块之间的空行上」完全可能 ——
            // 而 `index_of_line` 给出的是**上面那一块**（`first_line <= line` 的最后
            // 一个）。`flow_line_of_buffer_line` 里「目标在这一块内部」的判据是
            // `line <= block.last_line`，空行的行号比它大、那条会落空，函数会继续往下
            // 数到**下一块的顶**（第一版就这样差了一个块）。夹到 `last_line` 之后
            // 「空行 = 它上面那一块的顶」这条语义才成立。
            let probe = top_line.min(blocks[i].last_line);
            // 三段相加，缺一不可：
            //   `rows_before_window` —— 回看窗口起点到 `first_line` 的行数（**下界**，
            //                           见 [`Window::rows_before_window`]）；
            //   `rows_before(.., i)` —— 窗口首块到块 i 之间（窗口内）的行数；
            //   `flow_line_of_buffer_line(&blocks[i..], probe)` —— **从块 i 起**数到
            //   目标的那几行。
            rows_before_window
                .saturating_add(rows_before(blocks, cols, i))
                .saturating_add(flow_line_of_buffer_line(&blocks[i..], cols, probe))
        }
    }
}

/// **批次 4.4**：正文视口在两次刷新之间的**位移**（块内行数差，只算正向前进）。
///
/// # 为什么同步要算「位移」而不是「绝对位置」
///
/// 绝对位置需要「文档开头到这一屏之间有多少行」，而那个数**不在手里**
/// （见 [`Window::rows_before_window`] 的文档：`window_from` 只读一小段）。
/// 位移只需要「这两次之间跨过了多少块行 + 那些块在流里摊了几行」—— 而两次的块
/// **都在手里**（上一帧的 `Flow::blocks` 与新一帧的 `blocks`）。
///
/// # 返回值
///
/// 返回 `Some(位移行数)`（可为负）；`None` = 上一帧的锚点落在这一屏窗口之外
/// —— 用户一次滚了很多，此时「两帧之间跨了哪些块」不在手里，调用方应当退回用
/// 绝对下界定位（[`sync_target`]）。
pub fn sync_delta(
    blocks: &[Block],
    cols: u32,
    previous_line: u64,
    current_line: u64,
) -> Option<i64> {
    if previous_line == current_line {
        return Some(0);
    }
    // 两端都要在**这一份块表**里，否则差值没有意义（它们之间的块不在手里）。
    let a = index_of_line(blocks, previous_line)?;
    let b = index_of_line(blocks, current_line)?;
    let a_row = flow_line_of_buffer_line(blocks, cols, previous_line.min(blocks[a].last_line));
    let b_row = flow_line_of_buffer_line(blocks, cols, current_line.min(blocks[b].last_line));
    Some(b_row as i64 - a_row as i64)
}

// ══════════════════════════════════════════════════════════════════════
// 6. 读取：**唯一**的字节出口（于是「不吃全文」是可测的）
// ══════════════════════════════════════════════════════════════════════

/// 预览要读字节时的来源。
///
/// # 为什么是一个 trait 而不是直接收 `&mut Document`
///
/// 两个理由：
///
/// 1. **可测**：一个「记下每次读了多少字节」的假来源让「滚一屏读了多少」变成一条
///    **单测断言**，而不是只能靠外部探针跑一遍（`the_window_reader_never_reads_the_
///    whole_file`）。而真来源（`app::DocSource`）只是把 `Document::read_range` 包一层。
/// 2. **依赖方向**：本模块整条价值就在「零 Win32、零 `Document`」—— 它因此能在不建
///    窗口、不映射文件的情况下被单测。`Document` 属于 `projectdocs_core`，把它拖进来
///    会让这个纯逻辑模块依赖片段树。
pub trait BlockSource {
    /// 文档总字节数。
    fn len(&self) -> u64;
    /// 读 `[offset, offset + len)`（返回的实际长度按文件尾裁剪）。
    ///
    /// **每一次调用都要让 [`PREVIEW_READS`] 加一** —— 这是「启动零读取」那条断言的
    /// 执行点（与 `outline::read_file` 把自增写在 `File::open` 的下一行同一条纪律）。
    fn read(&mut self, offset: u64, len: u32) -> Vec<u8>;
    /// 第 `line` 行（0 基）的行首字节偏移。
    fn offset_of_line(&mut self, line: u64) -> Option<u64>;
    /// 文档总行数（精确时 `Some`）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    fn total_lines(&mut self) -> Option<u64>;
}

/// 一次「从缓冲行 `top` 起、往前回看一小段」的窗口读取结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Window {
    /// 读到的字节（从 `first_line` 的**行首**开始，对齐到行首）。
    pub bytes: Vec<u8>,
    /// 这段字节的第一行在文档里的行号（0 基）。
    pub first_line: u64,
    /// 读了几个字节（**这就是「滚一屏读了多少」的答案**）。
    pub read_bytes: u64,
    /// 调了几次 `read`。
    pub reads: u64,
    /// 是不是撞到了 [`LOOKBACK_BYTES`]（回看窗口用完了还没找到块边界）。
    pub lookback_full: bool,
    /// **批次 4.4**：`first_line` 之前有多少**折行行**（预览流坐标）—— **下界**。
    ///
    /// # 为什么它是下界，而不是一个「从文档头数出来的精确值」
    ///
    /// 「窗口在整份流里的第几行」需要「文档开头到窗口起点之间有多少块、每块折成
    /// 几行」，而那段内容**不在手里**（那正是 [`window_from`] 只读一小段的理由）。
    /// 回看窗口只给到 `first_line` 往上 `LOOKBACK_BYTES` 字节 —— 那一段能数出**它
    /// 自己**的行数，却数不出文档开头到它之间还有多少行。
    ///
    /// 所以本字段的语义是：「从**回看窗口的起点**到 `first_line` 是多少行」。
    /// 它是 `first_line` 在流里位置的**下界**，且差值随文档内容而变（实测一份 2 万块
    /// 的文档差 200 行；差多少取决于回看窗口与文档头之间有多少块）。
    ///
    /// # 那同步靠什么
    ///
    /// 靠**相对量**，而不是绝对量。预览记住「上一帧自己在流里的位置」与「上一帧的
    /// 锚点」，正文滚动的变化量（`Δtop_line` 换算成块的行数差）才是同步真正要加的
    /// 东西。绝对锚点只在一个地方用：**第一次**建立窗口时（`PreviewState::anchor`
    /// 还是空的），那时用一个下界意味着「预览从比正确位置略靠上的地方开始」——
    /// 不精确，但不撒谎，也不读全文。
    ///
    /// 这条取舍是本批次的核心决定，记在这里与提交正文里：**4.3 的「读量与文档大小
    /// 无关」不能被同步破坏**，所以同步只能靠局部量。
    pub rows_before_window: u64,
    /// **批次 4.4**：回看窗口的起点整行了没有（`false` = 撞上了 [`LOOKBACK_BYTES`]）。
    ///
    /// `false` 时 [`Window::rows_before_window`] 连「回看段自己的行数」都不完整
    /// （起点是半行）。
    pub anchor_exact: bool,
}

/// 读一个「从 `top` 行起」的窗口：**回看一小段 + 一屏的块**。
///
/// # 三步（每一步都只读**一小段**，与文档总大小无关）
///
/// 1. **回看**：从 `top` 行的行首往回最多 [`LOOKBACK_BYTES`] 字节，找一个「足够安全」
///    的起点（空行 / 围栏边界 / 文档头）。这样「`top` 是不是在代码块里」是由**上面
///    那几行**决定的，与全文无关。
/// 2. **前向**：从 `top` 行起读到「攒够 `want` 个块行」或到 [`MAX_BLOCKS`] /
///    文件尾。
/// 3. 两段拼起来交给 [`blocks`]（起点是 `first_line`）。
///
/// # 为什么回看要找「空行 / 围栏」而不是直接回看固定字节数
///
/// 因为块级状态（是不是在围栏里）是**跨行**的。从一个任意的字节偏移开始解析，会把
/// **半行**当成一行的开头，且「进入时在不在围栏里」是错的。回看找一个空行（段落
/// 边界，围栏状态必然是「不在围栏里」）或一个围栏行（翻转之后就对），就等价于
/// 「知道进入时的状态」。
///
/// # 计数：`source.read` **每一次**都归它自己负责
///
/// 本函数不碰 [`PREVIEW_READS`] —— 自增写在**真来源**的 `read` 里（`app::DocSource`
/// 那一侧，与 `outline::read_file` 把自增写在 `File::open` 下一行同一条纪律）。
/// 于是「有没有人在别处读了字节」这个问题只有一个答案：计数器在唯一出口上。
///
/// 假来源（测试里那个）**也**自增，于是单测能用同一个计数器断言「读了几段」。
///
/// # 一处已知限制（如实写出）
///
/// 若 [`LOOKBACK_BYTES`] 之内既没有空行也没有围栏行（一个 64 KiB 以上的巨型段落），
/// 窗口会从那个偏移起解析 —— 于是那个段落会被切成两段。它只影响「超大单段落」的
/// 视觉（多一个段间距），不影响任何行号或坐标。
pub fn window_from(source: &mut impl BlockSource, top: u64, want: usize) -> Window {
    let len = source.len();
    if len == 0 {
        return Window::default();
    }
    let top = top.min(len.saturating_sub(1));
    let mut read_bytes = 0u64;
    let mut reads = 0u64;
    let top_offset = source.offset_of_line(top).unwrap_or(0).min(len);
    // ── ① 回看：找一个安全起点 ────────────────────────────────────────────
    //
    // 多读 1 个字节确认「上一行有没有换行」。回看窗口是 `LOOKBACK_BYTES`，但实际读的
    // 常常远小于它（找到空行就停）。
    let back = top_offset.min(u64::from(LOOKBACK_BYTES));
    let from = top_offset - back;
    let look = source.read(from, u32::try_from(back).unwrap_or(u32::MAX));
    read_bytes += look.len() as u64;
    reads += 1;
    // 起点：`from` 之后第一个「安全行首」（行首且上一行是空行 / 围栏行 / 文档头）。
    let (start_offset, start_line) = if from == 0 {
        (0u64, 0u64)
    } else {
        match safe_start(&look, from) {
            // 找到了：它相对 `top` 是往回数的若干行，但**行号**只能从 `top` 反推。
            // 这里用「从 `look` 里数出它到 `top_offset` 之间有几种行尾」——
            // 与 `top - 行数` 同口径。
            Some(rel) => {
                let lines_back = look[rel..].iter().filter(|b| **b == b'\n').count() as u64;
                let start = from + rel as u64;
                (start, top.saturating_sub(lines_back))
            }
            // 回看窗口用完还没找到：从窗口起点开始（见本函数的「已知限制」）。
            None => (
                from + look.iter().position(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0) as u64,
                top.saturating_sub(look.iter().filter(|b| **b == b'\n').count() as u64),
            ),
        }
    };
    let lookback_full = from > 0 && start_offset == from;
    // ── ② 前向：读到攒够 `want` 行或到文件尾 ───────────────────────────────
    //
    // 一次读 `want × 200` 字节（一屏 40 行、平均每行 60 字节 ≈ 2.4 KB，给 8 KB 余量）。
    // 不够就再读一块，最多读到「`want` 行的块 + 余量」为止。
    //
    // 这里**不用**「读到文件尾再截断」：那是「滚一屏读全文」的做法，而本函数的
    // 全部意义就是不做它。
    let budget = (want.max(1) as u64).saturating_mul(256).max(8 * 1024);
    let mut forward = Vec::new();
    let mut offset = start_offset;
    while offset < len && (forward.len() as u64) < budget {
        let want_len = (budget - forward.len() as u64).min(u64::from(u32::MAX)) as u32;
        let chunk = source.read(offset, want_len);
        reads += 1;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        read_bytes += chunk.len() as u64;
        forward.extend_from_slice(&chunk);
        // 攒够 `want` 个**块**就停：数一数「空行分隔的段」的个数。
        if count_blocks(&forward) >= want {
            break;
        }
    }
    // 两段拼接：回看那段的尾部（从 `start_offset` 到 `top_offset`）+ 前向段。
    let mut bytes = Vec::with_capacity(
        (top_offset - start_offset) as usize + forward.len(),
    );
    let skip_in_look = (start_offset - from) as usize;
    let keep = (top_offset - start_offset) as usize;
    let look_part = &look[skip_in_look.min(look.len())..];
    let head_len = keep.min(look_part.len());
    bytes.extend_from_slice(&look_part[..head_len]);
    bytes.extend_from_slice(&forward);
    // 截到「整个块」的边界：末尾那半行丢掉（否则最后一个块会带半行）。
    if let Some(cut) = bytes.iter().rposition(|b| *b == b'\n') {
        bytes.truncate(cut + 1);
    }
    // ── ③ **批次 4.4**：窗口之前有多少行（同步的锚点）─────────────────────
    //
    // 只解析**回看段**（`bytes` 的前 `head_len` 个字节，即 `start_line..top` 那几行）。
    // 它就在手里，成本与文档大小无关；而 `forward` 那一段是窗口**里**的块，不该算进
    // 「之前」—— 所以按字节切开，而不是再读一次。
    //
    // # 为什么还要数一遍**行数**
    //
    // `blocks` 不产出「空行」块，而回看段往往**以空行开头**（`safe_start` 特意挑
    // 空行之后的行首）。于是「回看段里的块」数不完这一段的行数：第一块之前的空行
    // 不属于任何块，它们各自也占一行预览流。
    //
    // 第一版只用 `total_rows(回看段的块)`，实测差 `1999 − 1794 = 205` 行 —— 正好是
    // 回看段里那些空行。判据是「回看段的第一行号到第一块的行号之间差几行」：
    // 那几行没有块，各占一行。
    //
    // 这个「行数 vs 块数」的差**不是**可以忽略的小量：它随回看窗口里有多少个块间距
    // 而变，所以必须精确补上，否则预览的同步位置会随文档内容漂移。
    let (rows_before_window, anchor_exact) = if head_len == 0 {
        (0, true)
    } else {
        let (head, _) = blocks(&bytes[..head_len], start_line);
        // 回看段里「第一块之前」那些行（空行）各占流里的一行。
        let lead_blank = head
            .first()
            .map(|b| b.first_line.saturating_sub(start_line))
            .unwrap_or(1);
        (
            lead_blank.saturating_add(total_rows(&head, SYNC_COLS)),
            !lookback_full,
        )
    };
    Window {
        bytes,
        first_line: start_line,
        read_bytes,
        reads,
        lookback_full,
        rows_before_window,
        anchor_exact,
    }
}

/// 在回看窗口 `look`（起点在文档偏移 `base`）里找第一个**安全的行首**。
///
/// 「安全」= 从这里开始解析，进入时的块级状态是确定的：
///
/// | 种 | 判据 | 为什么安全 |
/// |---|---|---|
/// | 空行之后 | 行首、且这一行是空行 | 空行是块边界，围栏状态在这里不可能「是代码」|
/// | 围栏行 | 行首、且 [`crate::outline::is_fence`] | 围栏行翻转状态，从它开始是对的 |
///
/// 返回**相对 `look` 的字节下标**（那个行首）。找不到给 `None`。
fn safe_start(look: &[u8], base: u64) -> Option<usize> {
    let _ = base;
    // 第一行可能是半行（`from` 不在行首）→ 跳过它。
    let start = look.iter().position(|b| *b == b'\n')? + 1;
    let mut i = start;
    while i < look.len() {
        let end = look[i..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|p| i + p)
            .unwrap_or(look.len());
        let mut line = &look[i..end];
        if let Some(s) = line.strip_suffix(b"\r") {
            line = s;
        }
        let blank = line.iter().all(|b| *b == b' ' || *b == b'\t');
        if i > 0 && (blank || crate::outline::is_fence(line)) {
            return Some(i);
        }
        if end >= look.len() {
            return None;
        }
        i = end + 1;
    }
    None
}

/// 数一段字节里有几个「块」的粗估（空行分隔的段数）。
///
/// # 为什么是粗估
///
/// 它只用来决定「前向读够了没有」（[`window_from`] 的 ② ）。多读一点是安全的
/// （`blocks` 与 `flow` 都只取需要的），少读会让预览缺内容 —— 所以这个数**宁可小**。
/// 用「空行个数 + 1」是最小的那个估计（一块里可能有多个空行，但那样估出来的
/// 块数只会更少 → 多读，安全方向）。
fn count_blocks(bytes: &[u8]) -> usize {
    let mut n = 1usize;
    let mut blank = false;
    let mut at_line_start = true;
    for &b in bytes {
        if at_line_start {
            at_line_start = false;
            blank = true;
        }
        if b == b'\n' {
            if blank {
                n += 1;
            }
            at_line_start = true;
        } else if b != b' ' && b != b'\t' && b != b'\r' {
            blank = false;
        }
    }
    n
}

// ══════════════════════════════════════════════════════════════════════
// 7. 几何（与 outline::Rect 同一条纪律：**不用 `RECT`**，于是能单测）
// ══════════════════════════════════════════════════════════════════════

/// 一个逻辑矩形（客户区坐标，物理像素 —— 由 [`layout`] 乘好 `scale`）。
///
/// 与 `outline::Rect` / `results::Rect` / `filetree::TreeRect` 同一条纪律：**不共用**
/// 它们（四个模块的几何语义不同，共用会让一个模块的改动波及另外三个），也**不用**
/// Win32 的 `RECT`（那会让本模块无法在不建窗口的单测里被断言）。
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
    /// 命中的点是否落在**内部**（左闭右开、上闭下开 —— 边界归属必须唯一）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 宽（可能为 0）。
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 高（可能为 0）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// 边界的机器形态 `(left, top, right, bottom)` —— 给 `RECT` 用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn edges(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.right, self.bottom)
    }
}

/// 分屏的默认宽度（逻辑像素，96 DPI）。
///
/// # 为什么是 560 而不是 240（与侧栏同宽）
///
/// 预览要**读**：一段 40 个汉字的正文在 560 px（约 80 列）上折成两行，在 240 px 上
/// 要折成六行 —— 后者不但难读，还会让「滚一屏」的前进量大到失去上下文。560 px 在
/// 1280 px 窗口上给正文让出 720 px，两边都还能用。
pub const PANEL_WIDTH: i32 = 560;

/// 最小宽度（再窄就不画预览，而是**整个窗口**显示预览 —— 见 [`layout`]）。
pub const MIN_PANEL_WIDTH: i32 = 240;

/// **P4**：设置项 `preview.width` 的当前值（启动装一次；改设置立即生效）。
///
/// 与 `filetree` / `outline` 同一条纪律：绘制与命中都经过 [`panel_width`]，
/// 一处改、两处同源。
static PANEL_WIDTH_SETTING: AtomicI32 = AtomicI32::new(PANEL_WIDTH);

/// 当前预览面板宽度（夹在 240–900；窗口窄时由 [`panel_width`] 继续夹）。
pub fn panel_width_setting() -> i32 {
    PANEL_WIDTH_SETTING
        .load(Ordering::Relaxed)
        .clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH)
}

/// 装当前预览面板宽度。
pub fn set_panel_width(width: i32) {
    PANEL_WIDTH_SETTING.store(
        width.clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH),
        Ordering::Relaxed,
    );
}

/// **P4**：设置项 `preview.sync_scroll` 的当前值（启动装一次；改设置立即生效）。
///
/// `false` 时预览**完全不跟随正文**：用户滚到哪就停在哪（与「在预览上滚过一格」
/// 之后的形状相同）。`true`（缺省）保持批次 4.4 的单向同步。
static SYNC_SCROLL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 当前是否「正文滚动带动预览」。
pub fn sync_scroll() -> bool {
    SYNC_SCROLL.load(Ordering::Relaxed)
}

/// 装「正文滚动带动预览」开关。
pub fn set_sync_scroll(on: bool) {
    SYNC_SCROLL.store(on, Ordering::Relaxed);
}

/// 最大宽度（占客户区的一半，见 [`panel_width`]）。
pub const MAX_PANEL_WIDTH: i32 = 900;

/// 分屏的**最小正文宽度**：客户区减掉预览之后，正文至少要有这么宽。
///
/// 低于它时 [`panel_width`] 退化成「整窗替换」—— 一个 200 px 的正文区比没有正文更糟。
pub const MIN_BODY_WIDTH: i32 = 280;

/// 预览面板这一帧的几何。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// 整块面板（`None` = 这一帧不画预览）。
    pub panel: Option<Rect>,
    /// **整窗模式**：预览占了整个正文区（左侧没有正文）。
    ///
    /// 它有独立字段而不是「`panel.left == 0` 推断」：这两个事实在一条边界上重合
    /// （窗口刚好窄到临界值），推断会让「是否整窗」在那一帧翻转两次。
    pub full_window: bool,
    /// 顶栏的高度（像素；0 = 不画）。
    pub header_height: i32,
    /// 内容区（面板去掉顶栏那一块）。
    pub content: Option<Rect>,
}

impl Layout {
    /// 这一帧画不画预览。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_visible(&self) -> bool {
        self.panel.is_some()
    }

    /// 正文区右缘 = 预览的左缘（预览关着时是客户区右缘 = `None`）。
    ///
    /// 与 `filetree::TreeLayout::right_edge` 同一条纪律，但它压的是**右边**：
    /// 正文可用宽度 = `right_edge() - left_edge`。关着时返回 `None`，于是
    /// 「没有预览」那一帧的正文宽度与 4.2 之前**逐字节相同**。
#[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn body_right(&self) -> Option<i32> {
        self.panel.map(|p| p.left)
    }
}

/// 算预览的宽度：`PANEL_WIDTH × scale` 夹进 `[MIN, min(MAX, 客户区一半)]`。
///
/// 与 `outline::panel_width` / `filetree::panel_width` 同一条判据（窄窗口时不能吃掉
/// 正文），但返回 `0` 的语义不同：**预览宽度为 0 = 整窗显示预览**（而不是「不显示」）。
/// 那一步由 [`layout`] 决定 —— 宽度算出来是 0 时它给 `full_window = true`。
pub fn panel_width(client_width: i32, scale: f32) -> i32 {
    panel_width_for(panel_width_setting(), client_width, scale)
}

/// [`panel_width`] 的纯内核：给定「想要的逻辑宽度」，按窗口与缩放夹出像素宽。
pub fn panel_width_for(want_v96: i32, client_width: i32, scale: f32) -> i32 {
    if client_width <= 0 {
        return 0;
    }
    let want = scale_px(want_v96, scale);
    let min = scale_px(MIN_PANEL_WIDTH, scale);
    let max = scale_px(MAX_PANEL_WIDTH, scale).min(client_width / 2);
    if max < min || client_width - want < scale_px(MIN_BODY_WIDTH, scale) {
        // 分屏放不下正文：**整窗替换**（`0` 的法律含义见本函数的文档）。
        return 0;
    }
    want.clamp(min, max)
}

/// 算一帧的预览几何。
///
/// # 参数
///
/// - `client_width` / `client_height`：客户区（物理像素）。
/// - `status_height`：状态栏高度（预览不进状态栏那一条）。
/// - `left_edge`：正文区左缘（左边那条垂直通道被侧栏占着时的宽度）。
///
/// # 三种情形
///
/// | 条件 | 结果 |
/// |---|---|
/// | 宽度算出 0（窄窗口 / 侧栏太宽）| `full_window = true`，面板 = 正文区（`left_edge` 到右缘）|
/// | 正常 | 面板锚在**客户区右缘**，宽度见 [`panel_width`]|
/// | `client_width <= 0` | 不画（`panel = None`）|
///
/// # 为什么锚在右缘而不是左缘
///
/// 左边那一列是**侧栏的垂直通道**（文件树 / 结果列表 / 大纲三选一）。预览若也锚在
/// 左边，它就会与侧栏争同一块像素 —— 而那个通道的互斥规则（`hide_other_sidebars`）
/// 是为「一列」设计的，加第四样东西进去会让它变成一张优先级表。锚在**右边**之后，
/// 预览与侧栏在结构上不相交：两者可以同时存在（大纲在左、预览在右），而正文被夹在
/// 中间。这是本批次关于「预览占哪里」的**核心决定**，理由写在提交正文与模块文档里。
/// [`layout_in`] 的经典入口：面板从客户区 `y = 0` 起。
#[cfg_attr(not(test), allow(dead_code))]
pub fn layout(
    client_width: i32,
    client_height: i32,
    status_height: i32,
    left_edge: i32,
    header_height: i32,
    scale: f32,
) -> Layout {
    layout_in(
        client_width,
        client_height,
        status_height,
        left_edge,
        header_height,
        scale,
        0,
    )
}

/// **阶段六批次 3**：与 [`layout`] 相同，但面板从 `top_offset` 起。
pub fn layout_in(
    client_width: i32,
    client_height: i32,
    status_height: i32,
    left_edge: i32,
    header_height: i32,
    scale: f32,
    top_offset: i32,
) -> Layout {
    layout_core(
        client_width,
        client_height,
        status_height,
        left_edge,
        header_height,
        scale,
        top_offset,
        false,
    )
}

/// **切片 G3（ROADMAP §4.7）**：纯预览页的几何 —— 预览**占满正文区**（整窗模式）。
///
/// # 与 [`layout_in`] 的关系：同一条比较链，**没有第二套常量**
///
/// 「整窗」不是另算一份矩形，而是把 [`layout_in`] 里那个 `want <= 0 → 全窗` 的
/// 分支**强制成立**：面板从 `left_edge` 铺到客户区右缘（`status_height` 由调用方
/// 给 —— 纯预览页的状态栏高度是 0），顶栏高度照旧来自 `header_height`。
/// 于是「预览整窗时正文区右缘 = 0」这条既有判据（`minimap::gutter` 的
/// `editor_right <= left`）在纯预览页上自动成立，绘制层不需要新分支。
///
/// # 参数
///
/// 与 [`layout_in`] 完全相同。`top_offset` 是 chrome（标题行 / 菜单 / 工具栏）
/// 的下缘 —— 纯预览页保留这三条带，预览从它们下面开始。
pub fn layout_full(
    client_width: i32,
    client_height: i32,
    status_height: i32,
    left_edge: i32,
    header_height: i32,
    scale: f32,
    top_offset: i32,
) -> Layout {
    layout_core(
        client_width,
        client_height,
        status_height,
        left_edge,
        header_height,
        scale,
        top_offset,
        true,
    )
}

/// [`layout`] / [`layout_in`] / [`layout_full`] 的**唯一**内核。
fn layout_core(
    client_width: i32,
    client_height: i32,
    status_height: i32,
    left_edge: i32,
    header_height: i32,
    scale: f32,
    top_offset: i32,
    full_window: bool,
) -> Layout {
    if client_width <= 0 || client_height <= 0 {
        return Layout::default();
    }
    let bottom = (client_height - status_height).max(0);
    let base = top_offset.max(0).min(bottom);
    let left = left_edge.max(0).min(client_width);
    let (panel_left, full_window) = if full_window {
        // **切片 G3**：纯预览页 —— 编辑器面让位，面板从正文区左缘铺到客户区右缘。
        (left, true)
    } else {
        let want = panel_width((client_width - left).max(0), scale);
        if want <= 0 {
            (left, true)
        } else {
            ((client_width - want).max(left), false)
        }
    };
    if client_width - panel_left <= 1 || bottom <= base {
        return Layout::default();
    }
    let panel = Rect {
        left: panel_left,
        top: base,
        right: client_width,
        bottom,
    };
    let header_h = header_height.max(0).min(bottom - base);
    Layout {
        panel: Some(panel),
        full_window,
        header_height: header_h,
        content: Some(Rect {
            left: panel.left,
            top: base + header_h,
            right: panel.right,
            bottom,
        }),
    }
}

/// 把逻辑像素乘上缩放系数（与 `view::scale_px` / `outline` 里那个副本同一个口径）。
///
/// 复制一份而不是复用 `view::scale_px`：那个是 `pub(crate)`，用它会让本模块依赖
/// `view`（进而依赖 Win32 的类型）—— 而本模块的整条价值就在于「零 Win32」。
fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

/// 让**所有**碰 [`PREVIEW_READS`] 的测试串行 —— 它是进程级计数器。
///
/// # 为什么需要它（与 `outline::outline_reads_lock` 同一个坑）
///
/// 断言的是差**恰好等于**某个数。`cargo test` 默认多线程，同一时刻另一个测试读一段
/// 字节，它就会变成「多 1」。修法与 2.1 的 `real_fs_lock` / 4.1 的 `outline_reads_lock`
/// 同一条。
///
/// # 它只有**一把**，而且全项目共用
///
/// 本文件曾经同时存在两把「叫 `reads_lock`」的锁：这一把 `pub(crate)` 的，和
/// `preview/tests.rs` 里自己 `static` 一份的。名字与签名完全一样，于是谁也没发现
/// 它们不是同一把 `Mutex` —— 两条测试各拿各的，等于都没锁。
///
/// 现在的纪律是：**本模块的测试一条都不自己定义锁**，全部调到这一处；
/// `main::tests` 里那条启动断言（它也断言 `PREVIEW_READS` 的增量为 0）调同一处。
/// 谁改、谁断言，都必须用这一把。
#[cfg(test)]
pub(crate) fn reads_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests;
