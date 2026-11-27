//! **`Tab` / `Shift+Tab` 的缩进策略**（SPEC FR-2.6 的前半：「支持 Tab/空格切换」）。
//!
//! # 这个模块只回答三个问题，一个字节都不写
//!
//! | 问题 | 答在哪 |
//! |---|---|
//! | 这个文件该用 **Tab 字符**还是 **N 个空格**？ | [`IndentStyle::for_lang`] |
//! | `Tab` 要在光标处插**哪些字节**？ | [`body_tab`] |
//! | `Shift+Tab` 要从当前行行首**删掉哪一段字节**？ | [`body_shift_tab`] |
//!
//! 三个都是**纯函数**：不碰 `Document`、不碰 `Editor`、不碰 Win32。理由与
//! `crate::search_panel` / `crate::close` 同一条纪律 —— 判断逻辑留在能被单测
//! 一个字节一个字节断言的地方，`key_ops` 和 `apply_edit` 只负责把它接上。
//! 上一版的 `Tab` 之所以「按下去什么都不会发生」，正是因为判断与接线混在
//! 一个 140 行的 `key_ops` 里，缺一个分支没有任何东西会红。
//!
//! # 四种模式下 `Tab` 各自是什么（这张表是契约，`app::key_ops` 引用它）
//!
//! | 模式 | `Tab` | `Shift+Tab` | 谁拦的 |
//! |---|---|---|---|
//! | **正文**（默认） | 在光标处插入一级缩进 | 剪掉当前行行首一级缩进 | 无（本模块） |
//! | **输入条**（`Ctrl+G`，`prompt_open`） | 吞掉，什么都没有 | 吞掉，什么都没有 | `key_ops` 的第一层 `if` |
//! | **搜索条**（`Ctrl+F` / `Ctrl+H`，`search_open`） | 替换条：切「查找/替换为」字段；查找条：吞掉 | 同 `Tab`（原文如此，不变） | `key_ops` 的第三层 `if` |
//! | **关窗确认面板**（`WM_CLOSE` 之后） | 吞掉（面板只认 `S` / `N` / `Esc`） | 吞掉 | `key_ops` 的第二层 `if` |
//!
//! 为什么输入条 / 关窗面板这两层的「吞掉」**不改**：这两处本来就只认三个键
//! （输入条 `Enter` / `Esc` / `Backspace`，面板 `S` / `N` / `Esc`），而一个开着的问题
//! 不该被「随便按了个键」解雇。把 `Tab` 加进去只会让这两层的语义无谓地变宽，
//! 且没有任何需求要求它 —— 本批次只补「正文模式下 `Tab` 无行为」这一个缺口。
//!
//! # 为什么配置走环境变量，而不是命令行参数
//!
//! 仓库里已经有两套「可配置」的做法，而且分工很清楚：
//!
//! - **改行为的开关**（`--readonly` / `--tier` / `--json`）走 `crate::args`，因为它们
//!   是**一次调用**的性质（脚本给这个文件加 `--tier plain`，不该影响下一次打开）；
//! - **用户偏好**（`PDC_LAYER` / `PDC_T1_HINT_MS` / `PDC_DEBUG_*`）走环境变量，
//!   因为它们属于**这个人这台机器**，不是这一次调用。
//!
//! 缩进宽度与「Tab 还是空格」是后者：它跨文件、跨调用保持不变，而且
//! **`key_ops` 拿不到 `ParsedArgs`**（它是 `wnd_proc` 那条路上的裸函数，只收
//! `(vk, ctrl, shift, prompt_open)`）。为此去把 `ParsedArgs` 一路传进窗口过程，
//! 或者为此发明一层「配置框架」，代价都远大于收益 —— 见模块末尾「刻意不做的事」。
//!
//! 所以本批次只加**两个**环境变量，与 `PDC_T1_HINT_MS` 同一种写法（带非法值回退、
//! 带单测）：
//!
//! | 变量 | 取值 | 缺省 |
//! |---|---|---|
//! | `PDC_TAB_WIDTH` | `1..=16` 的整数 | `4`（与 `projectdocs_text::width::TAB_WIDTH` 同一个数） |
//! | `PDC_USE_SPACES` | `1` / `true` / `spaces` / `0` / `false` / `tabs` | 按语言判定 |
//!
//! **刻意不做**的是「`.editorconfig` / 项目配置文件」：那要一套新的文件发现与解析，
//! 是本批次工时（0.5 天）的数十倍，而且没有任何需求点名要它。它出现的位置应当是
//! 「多文档模型」稳定之后的独立一项 —— 那时 `Document` 才真的知道自己是「项目里的
//! 哪个文件」，而不是「用户双击的那个路径」。

use projectdocs_text::Lang;

/// 缩进宽度的缺省值（= `projectdocs_text::width::TAB_WIDTH`）。
///
/// 为什么直接引用排版层的 `TAB_WIDTH` 而不是再写一个 `4`：制表符的**显示**按 4 列
/// 推进（`layout` 与 `view` 共用 `tab_advance`），插进去的**空格数**若与它不同，
/// 一个「4 空格缩进」的文件在屏幕上会比同深度的「真 Tab 缩进」浅一截 —— 而用户
/// 看见的两种缩进一样深，才是「Tab/空格切换」这件事的意义。
pub const DEFAULT_WIDTH: u32 = projectdocs_text::TAB_WIDTH;

/// 缩进宽度的上限。
///
/// `Tab` 的最小作用是「插入缩进」，而 17 个空格的缩进已经比本项目任何一屏都宽的
/// 行首还长；再大只可能是环境变量写错（比如把列宽当成了缩进宽度）。
/// 与 `PDC_TAB_WIDTH` 的取值检查绑在一起 —— 见 [`IndentStyle::from_parts`]。
pub const MAX_WIDTH: u32 = 16;

/// 一个文件用哪种缩进：真 `\t`，还是 `width` 个空格。
///
/// # 为什么这**不是**一个「全局设置」
///
/// 需求原文是「按语言规则」（FR-2.6），所以判定是**逐文件**的：打开 `main.rs`
/// 按 4 空格，打开同一目录里的 `Makefile` 按真 `\t`。把「现在用哪种」收进
/// 一个 `Copy` 结构、由 `app.rs` 在打开时定下（与 `highlight_lang` 同一条纪律），
/// 就不可能出现「按语言判定」与「用户偏好」两处各自记一份、偶尔不一致的局面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndentStyle {
    /// 用真 `\t` 吗（`false` = 用空格）。
    pub tabs: bool,
    /// 一级缩进等于几个**空格**的宽度。
    ///
    /// 用 `\t` 时它仍然有意义：`Shift+Tab` 要按它算「一级是多少列」，
    /// 而且「`\t` 与 `width` 个空格显示成一样深」这条性质靠它成立。
    pub width: u32,
}

impl IndentStyle {
    /// 按语言判定（**需求 FR-2.6 的「按语言规则」就是这一个函数**）。
    ///
    /// | 语言 | 缩进 | 依据 |
    /// |---|---|---|
    /// | `Makefile` | 真 `\t` | **不是风格偏好，是语法**：配方行（recipe）必须以 Tab 开头，用空格写的 makefile 会被 `make` 判成 `missing separator` 直接失败 |
    /// | Rust / C / C++ / C# / Java / Kotlin / Scala / Go / Swift / ObjC / Dart / Zig / Groovy（大括号语系） | 4 空格 | `rustfmt` 与 `clang-format` 的缺省；这一族里没人用真 Tab（真 Tab 在跨编辑器/跨查看器时列宽不稳） |
    /// | JS / TS / JSX | 4 空格 | 与上一族同因；本项目的缺省宽度是 4 |
    /// | 其余（Python / YAML / 配置 / Markdown / 纯文本……） | 4 空格 | **默认值**。它们里有的语言明文禁止 Tab 做缩进（Python 3 直接 `TabError`），所以 4 空格是唯一安全的兜底，不是「懒得判定」 |
    ///
    /// 之所以把「大括号语系」与「其余」都写成 4 空格，仍然分两支列出：
    /// 表里写清哪些语言是**主动选的**空格、哪些是**兜底**的空格，将来若要引入
    /// 「2 空格的 Go / 1 空格的 Ruby」这类逐语言宽度，改的是前一支而不是兜底。
    pub const fn for_lang(lang: Lang) -> Self {
        let tabs = matches!(lang, Lang::Makefile);
        Self {
            tabs,
            width: DEFAULT_WIDTH,
        }
    }

    /// 用户显式选择（`PDC_USE_SPACES` / `PDC_TAB_WIDTH` 生效之后）覆盖语言判定。
    ///
    /// `use_spaces` 是**三态**而不是 `bool`：`None` = 环境变量没设，此时才按语言判。
    /// 写成 `bool` 就没法表达「用户没说话」，于是语言判定会被一个缺省的 `false`
    /// （= 用真 Tab）永久压掉 —— 那正是「按语言规则」这条需求失效的样子。
    pub const fn resolve(lang: Lang, use_spaces: Option<bool>, width: Option<u32>) -> Self {
        let auto = Self::for_lang(lang);
        Self {
            tabs: match use_spaces {
                // 用户明说用空格 → 空格；明说用 Tab → 真 Tab。
                Some(spaces) => !spaces,
                None => auto.tabs,
            },
            // `None` = 用户没设宽度 → 保留语言判定给的宽度。
            width: match width {
                Some(w) => w,
                None => auto.width,
            },
        }
    }

    /// 一级缩进的字节（`\t` 或 N 个空格）。
    ///
    /// 返回 `&'static [u8]` 是不可能的（宽度是运行时值），所以这里返回 `Vec` ——
    /// 长度 ≤ [`MAX_WIDTH`]，分配可以忽略；而且它只在用户按下 `Tab` 时发生一次，
    /// **不在**启动路径上。
    pub fn unit(&self) -> Vec<u8> {
        if self.tabs {
            vec![b'\t']
        } else {
            vec![b' '; self.width as usize]
        }
    }
}

/// 一次缩进/反缩进要写进文档的东西。
///
/// # 为什么是「两个偏移 + 一段字节」，而不是「一串按键」
///
/// `apply_edit` 的那条路径只接受**一个**事务（`Document::replace` 一次）。
/// 若把「反缩进」写成「按 N 次退格」，那就是 N 个事务：撤销栈上会留下 N 个单元，
/// 用户按一次 `Ctrl+Z` 只撤销一个空格 —— 一次用户动作对应一个撤销单元，这条性质
/// 必须由返回值的形状保证，而不是由调用方记性保证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndentEdit {
    /// 要替换的区间起点（文档字节偏移）。
    pub start: u64,
    /// 要替换的区间终点（文档字节偏移；等于 `start` 时是纯插入）。
    pub end: u64,
    /// 替换成什么字节（空 = 纯删除）。
    pub bytes: Vec<u8>,
    /// 改完之后光标/选区的**新落点**（文档字节偏移）。
    pub caret: u64,
}

/// `Tab` 在正文模式下要做什么：在 `caret` 处插入一级缩进。
///
/// # 有选区时**替换选区**，与本项目其余编辑路径一致
///
/// `Editor::insert` 的语义是「有选区先替换」（见 `crate::editor` 的模块文档：
/// 选中再打字 = 覆盖）。`Tab` 是这个语义在「插入一段固定字节」上的同一件事 ——
/// 若在这里特判成「不碰选区」，用户选中一段文字按 `Tab` 会得到
/// 「文字还在、缩进插在选区头/尾某一个端点」，那与本项目所有其它编辑输入都不一致。
pub fn body_tab(caret: crate::caret::Caret, style: IndentStyle) -> IndentEdit {
    let (start, end) = match caret.selection() {
        Some((a, b)) => (a, b),
        None => (caret.head, caret.head),
    };
    let bytes = style.unit();
    let caret = start + bytes.len() as u64;
    IndentEdit {
        start,
        end,
        bytes,
        caret,
    }
}

/// `Shift+Tab` 在正文模式下要做什么：剪掉当前行行首的**一级**缩进。
///
/// # 取舍一：只作用于**光标所在行**，不支持多行块缩进/反缩进
///
/// 选区跨多行时，本函数只看 `caret.head` 落在哪一行。理由：
///
/// 1. **多行反缩进要跨行删字节**，每一行都得「读行首 → 算删多少 → 改偏移」，
///    而本项目的编辑事务偏移在删除过程中会左移；在一条 300 行的选区上按一次
///    `Shift+Tab`，很容易写出「删了第 3 行、第 4 行的偏移还算成原值」这类错位。
/// 2. 需求（FR-2.6）只要求「Tab/空格切换」，没有点名多行块操作；本批次
///    的验收也不含它。
/// 3. **做一半更糟**：若多行时只缩第一行而不管其余行，用户会以为整块都缩了。
///
/// 所以这里**明确不做**，而不是静默留空：多行的 `Tab` 照样是「替换选区」
/// （[`body_tab`]），多行的 `Shift+Tab` 是「只剪 `caret.head` 那一行」——
/// 与 Vim 的 `<<`、VS Code 的 `Shift+Tab` 都不同，这是本批次已知且记录在案的
/// 偏差，作为后续项。**单行**（含无选区）的两种操作是完全正确的。
///
/// # 取舍二：只删「光标行行首**纯缩进**那一段」，且最多删一级
///
/// - 「行首纯缩进」= 行首连续的空格与 Tab，遇到第一个别的字节就停。所以
///   `    foo` 能反缩进，`foo    bar`（缩进不在行首）不能 —— 删掉行中间的空格
///   会改变代码本身的对齐语义，不是「减少一级缩进」。
/// - 「最多一级」：光标在第 8 列的缩进里按一次，只剪到第 4 列。
///   若按「整段缩进全剪掉」，那么「一次 `Shift+Tab` 退一级」这个与所有编辑器一致的
///   手感就没了，而且从第 12 列连按两次是无法表达的。
/// - **不吸附到制表位**：删的就是那 `width` 个字节（或一个 `\t`）。需求写明
///   「减少一级缩进」，而不是「把光标左移到上一个制表位」—— 后者在混合缩进
///   （前面是 2 个空格、后面一个 Tab）的行上会给出一个用户预料不到的宽度。
///
/// # 返回 `None`：这一行没有可剪的缩进（什么都不做，**不是**被拒绝）
///
/// `Shift+Tab` 在顶格行上无事可做，这与「文档首按退格」是同一种局面：
/// 返回 `None`，由调用方报 `Unchanged`（不显示提示、不弄脏文档）。
pub fn body_shift_tab(
    caret: crate::caret::Caret,
    line_start: u64,
    line_head: &[u8],
    style: IndentStyle,
) -> Option<IndentEdit> {
    // 只数行首那一段空白。`line_head` 是**行首开始**的字节（调用方保证），
    // 所以「连续空格 / Tab 的前缀」就是这一行的缩进。
    let indent_len = line_head
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count() as u64;
    if indent_len == 0 {
        return None;
    }
    // 一级的长度：用真 Tab 时是 1 个字节，用空格时是 `width` 个字节。
    //
    // 但**删的量还要受行首实际有几个字节约束**：一行只有 2 个空格（而宽度是 4）时，
    // 「一级」只能是那 2 个 —— 否则 `end` 会越过缩进、删到正文里第一个字，那是
    // 真的数据损坏。这条 `min` 就是防止它的唯一一处。
    let want = if style.tabs {
        1
    } else {
        u64::from(style.width)
    };
    let cut = want.min(indent_len);
    let start = line_start;
    let end = line_start + cut;
    // 光标/选区落点：整体左移 `cut`，但不越过新的行首。
    //
    // 为什么不是「保持 `Caret` 原样」：`head` 在缩进里（第 3 列）时，删掉前 4 个
    // 空格之后同一个「第 3 列」已经不存在了，`head` 会落到行首之后第 7 个字节上
    // —— 用户按一次 `Shift+Tab`，光标却**往右飘**了 4 列，这是最刺眼的一类错。
    // 夹到 `end`（新的行首）与原来位置之间，两类情形都对：
    // 光标在缩进里 → 落到新行首；光标在正文里 → 整体左移一级。
    let shift = |p: u64| p.saturating_sub(cut).max(start);
    let caret_new = crate::caret::Caret {
        anchor: shift(caret.anchor),
        head: shift(caret.head),
        goal: None,
    };
    Some(IndentEdit {
        start,
        end,
        bytes: Vec::new(),
        caret: caret_new.head,
    })
}

/// 当前进程的环境变量（**唯一**读取处，见模块文档「配置入口」）。
///
/// 分成一个结构而不是在两处各调 `std::env::var`：单测要能构造任意取值，
/// 而生产路径要在打开文件时读**一次**（不是每次按键读一次 —— `std::env::var`
/// 每次都要查进程环境块，这在按键热路径上是白花的钱）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    /// `PDC_USE_SPACES`：`Some(true)` 强制空格，`Some(false)` 强制真 Tab，
    /// `None` = 没设 → 按语言判。
    pub use_spaces: Option<bool>,
    /// `PDC_TAB_WIDTH`：`Some(n)` 用 n，`None` = 没设 → 用 [`DEFAULT_WIDTH`]。
    pub width: Option<u32>,
}

impl Prefs {
    /// 从当前进程环境读一次。
    ///
    /// # 非法值静默回退（与 `PDC_T1_HINT_MS` 同一条纪律）
    ///
    /// `PDC_TAB_WIDTH=abc` / `PDC_TAB_WIDTH=0` / `PDC_TAB_WIDTH=999` 都当作**没设**。
    /// 为什么不像 `--tier struct` 那样报错：命令行参数写错时用户正在敲一条命令、
    /// 看得见错误；而环境变量写错可能是一个月前设的、影响每一次打开，
    /// 一次「打不开文件」远不如「按缺省宽度工作」有用地表达这件事。
    pub fn from_env() -> Self {
        Self {
            use_spaces: std::env::var("PDC_USE_SPACES").ok().and_then(|v| parse_bool(&v)),
            width: std::env::var("PDC_TAB_WIDTH")
                .ok()
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|w| (1..=MAX_WIDTH).contains(w)),
        }
    }

    /// 用这份偏好 + 识别出的语言，决定这个文件怎么缩进。
    pub const fn style(self, lang: Lang) -> IndentStyle {
        IndentStyle::resolve(lang, self.use_spaces, self.width)
    }
}

/// `PDC_USE_SPACES` 的取值。
///
/// 认六种写法而不是只认 `1`/`0`：环境变量是手敲的，`true` / `spaces` 是最自然的
/// 两种写法，而写错时回退到「按语言判」（`None`）比回退到一个猜测值安全。
pub(crate) fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "spaces" | "space" => Some(true),
        "0" | "false" | "no" | "tabs" | "tab" => Some(false),
        _ => None,
    }
}

// ── 本批次**刻意不做**的事（写在模块末尾，作为后续项的锚点）─────────────
//
// # 回车后的自动缩进（FR-2.6 后半「按语言规则」的另一种读法）
//
// 本次不做，理由三条：
//
// 1. 仓库里**没有**现成实现 —— `EditKey::Enter` 只是 `editor.insert(doc, eol)` 一条
//    纯换行，所以这不是「接一下就好」；
// 2. 它需要「当前行缩进 + 语言规则（`{}` 之后加一级、`case` 对齐、Python 的 `:`……）」，
//    那是每个语言一张表的工作量，远超本批次（0.5 天）；
// 3. 做一半（只会照抄上一行缩进、不会因 `{}` 增减）会让用户在大括号语言里每按一次
//    回车就多出半级 —— **比没有更糟**。
//
// 这里不写成一个 `pub const` 占位：一个没人读的常量只会被 `dead_code` 警告抓出来，
// 而它本来的用途（当字符串 grep 锚点）用注释就能满足。测试 `IndentStyle::for_lang`
// 那一组已经把「按语言判定」这件事钉住，自动缩进真做的时候会在同一处扩。
//
// # 多行块的缩进 / 反缩进（`Tab` / `Shift+Tab` 作用于跨行选区）
//
// 见 [`body_shift_tab`] 的文档「取舍一」：只作用于光标所在行，**明确不做**多行块
// 操作，理由是会跨行删字节、偏移在删除过程中左移，容易写出错位；而需求没点名要它。

#[cfg(test)]
mod tests;
