//! **光标与选择**：像素 ↔ (行, 列) ↔ 字节偏移 —— 纯逻辑，一个 Win32 类型都不出现。
//!
//! # 为什么这一层必须和 Win32 分开
//!
//! SPEC 的风险表点名了一条：「**单一坐标转换函数；大量单测**」。这条风险说的是同一个
//! 事实有三种表示（屏幕像素、行列、字节偏移），而它们之间一旦有两份换算代码，就会出现
//! 「光标视觉上在这一列、实际插在另一列」这类**只能靠肉眼发现**的 bug。
//!
//! 所以本模块把三种表示的换算全部收进 [`Row`]（行内）+ [`Grid`]（视口内），并且
//! 每条箭头都**只有一个**实现：
//!
//! ```text
//! 像素 (x, y) ──Grid::line_at_y / column_at_x──▶ (行, 屏幕列)
//! (行, 屏幕列) ──Row::offset_at_column──────────▶ 行内字节偏移
//! 字节偏移 ──Row::column_of_rel + Grid::x_of_column──▶ 像素 x
//! ```
//!
//! `app.rs` **只用**这些函数，不写第二份换算。单测在 `caret/tests.rs`，覆盖：行内移动、
//! 跨行保列、选区、UTF-8 边界、CJK/Tab 列宽、超长行。它们全都不建窗口 ——
//! 这就是把这一层拆出来的直接收益。
//!
//! # 列的语义（两套，别混）
//!
//! | 名字 | 含义 | 谁用 |
//! |---|---|---|
//! | **屏幕列** | 像素列：CJK 2、Tab 按 4 列制表位推进、控制符 0 | 画光标、鼠标定位 |
//! | **逻辑列**（`target`） | 字符序号：Tab 与 CJK 都算 1 | 上下移动**保列** |
//!
//! 为什么保列要用逻辑列：`\t\t\tx` 与 `aaa x` 的屏幕第 5 列可以是完全不同的位置，
//! 但用户心里数的是「第几个字符」。用屏幕列保列会让上下移动在 Tab 与中文行之间
//! 莫名漂移 —— 这是上一版尝试里真实发生过的现象。两套列各有各的用处，换算点各只有一个。
//!
//! # 行号从哪来
//!
//! 从 [`TextSource::line_of`]（= `Document::line_of_offset`，P4a 已带稀疏锚点缓存）。
//! 本模块**自己不算行号** —— 算行号要对齐 CRLF、裸 CR、末行无行尾三条判据，那是
//! `core` 的定义（P3 有整套单测）。这里再写一份就是「同一件事有两个定义」。

use projectdocs_text::width::{char_width, tab_advance};
use projectdocs_text::RenderedRow;

use crate::visual::Map;

/// 一次「按行读」最多读多少字节。
///
/// 64 KiB 与首屏同一个口径（`FIRST_SCREEN_READ_BYTES`）。光标只要**一行**，而
/// 64 KiB 已能装下 819 行平均 80 字节的内容 —— 再多的部分对「这一行从哪开始、
/// 光标在第几列」毫无帮助。上界存在的意义不是「够用」，而是让「读多少」有一个
/// 写死的数字，从而可以被基准断言（`benches/keystroke` 的
/// `bytes_read_per_key_p50 <= 128 KiB`）。
///
/// 真正把它变成**硬上界**的地方是 `editor::DocSource::read`：它把调用方要的长度
/// 硬钳到 [`ROW_READ`]。本模块的 [`TextSource::row_at`] 只是**也**钳一次
/// （双重保护，代价是一次 `min`）。
pub const ROW_READ: u32 = 64 * 1024;

// ── 字节 ↔ 字符 ──────────────────────────────────────────────────────────

/// 一行字节里的字符序列，**带每个字符的行内字节偏移**。
///
/// 非法 UTF-8 用一个 U+FFFD 顶替并**只吃一个字节**（与 `text::width::next_char`
/// 的「内容非法只吃 1 字节」一致），因此偏移始终单调前进，不会死循环、不会 panic。
///
/// 单独一个函数而不是每处内联：`Row` 的六个换算必须用**同一套**字符切分，否则
/// 「列数」与「列→偏移」会各自认为这一行有不同数量的字符 —— 那正是光标画歪的经典成因。
fn chars_with_offsets(bytes: &[u8]) -> Vec<(usize, char)> {
    let mut out = Vec::with_capacity(bytes.len().min(4096));
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let need = match b {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 0, // 0x80..=0xC1 / 0xF5..：续字节或非法首字节
        };
        if need == 1 {
            out.push((i, b as char));
            i += 1;
            continue;
        }
        if need > 1 && i + need <= bytes.len() {
            if let Ok(s) = std::str::from_utf8(&bytes[i..i + need]) {
                if let Some(ch) = s.chars().next() {
                    out.push((i, ch));
                    i += need;
                    continue;
                }
            }
        }
        out.push((i, '\u{FFFD}'));
        i += 1;
    }
    out
}

/// 一个字符占的屏幕列数（Tab 按当前列推进到下一个 4 列制表位）。
fn advance_of(ch: char, screen_col: u32) -> u32 {
    if ch == '\t' {
        tab_advance(screen_col) - screen_col
    } else {
        u32::from(char_width(ch))
    }
}

// ── 一行 ────────────────────────────────────────────────────────────────

/// 一行在光标路径上的形态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// 行首的字节偏移（`None` = 行号越界）。
    pub start: Option<u64>,
    /// 行尾的字节数（0 / 1 / 2）。
    ///
    /// **它是「行长」的一部分但不占列**：`End`/`→` 必须能停在行尾之后
    /// （下一个行首），而列数不该把它算进去。
    pub eol_len: u32,
    /// 这一行延伸到文件尾（后面没有行尾）。
    pub eof: bool,
    /// 行内容（不含行尾，且不超过 [`ROW_READ`]）。
    pub text: Vec<u8>,
}

impl Row {
    /// 屏幕列数（与排版层同一套 `char_width` / `tab_advance`，不是另写的近似）。
    #[cfg(test)]
    pub fn columns(&self) -> u32 {
        let mut col = 0u32;
        for (_, ch) in chars_with_offsets(&self.text) {
            col += advance_of(ch, col);
        }
        col
    }

    /// 行内字节偏移 → 屏幕列（`rel` 越界时按行尾算）。
    pub fn column_of_rel(&self, rel: u32) -> u32 {
        let mut col = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            if off >= rel as usize {
                break;
            }
            col += advance_of(ch, col);
        }
        col
    }

    /// 屏幕列 → 行内字节偏移。
    ///
    /// **点在宽字符的哪一半就落到哪一边**：位置 p 落在某个字符的 `[起点, 起点+半宽)`
    /// 之内 → 落到该字符**起点**；落在 `[起点+半宽, 下一个字符起点)` 之内 → 落到
    /// 该字符**之后**。这样「点两下同一个像素」永远得到同一个位置，而点在汉字右半边
    /// 时又符合「我想放在这个字后面」的直觉。
    ///
    /// `advance == 0` 的字符（控制符、零宽符）不占任何列，**不参与命中** ——
    /// 否则光标会把一个看不见的字符当成一格，鼠标点哪里都像是「没动」。
    pub fn offset_at_column(&self, col: u32) -> u32 {
        let mut screen = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            let adv = advance_of(ch, screen);
            if adv == 0 {
                continue;
            }
            let next = screen + adv;
            if col < next {
                return if col < screen + adv / 2 {
                    off as u32
                } else {
                    (off + ch.len_utf8()) as u32
                };
            }
            screen = next;
        }
        self.text.len() as u32
    }

    /// 屏幕列 → 行内字节偏移（**列选择**用：取「这一列的第一个字符起点」）。
    ///
    /// 与 [`Row::offset_at_column`] 的区别：那个是**鼠标命中**语义（点在宽字符
    /// 右半边落到字后），这个是**矩形选择**语义（列 0 必须给出字节 0，否则整块
    /// 选择会整体右移一格）。列落在宽字符中间时取该字符之后（与鼠标的右半边一致）。
    pub fn boundary_at_column(&self, col: u32) -> u32 {
        let mut screen = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            let adv = advance_of(ch, screen);
            if adv == 0 {
                continue;
            }
            if col <= screen {
                return off as u32;
            }
            screen += adv;
            if col < screen {
                return (off + ch.len_utf8()) as u32;
            }
        }
        self.text.len() as u32
    }

    /// **阶段四 1.1c**：段内屏幕列 → 行内字节偏移，用于**视觉行上下移动**。
    ///
    /// 与 [`offset_at_column`](Self::offset_at_column) 的差别只有**取整方向**：
    /// 那个是鼠标命中（落在字右半边就取字后），这个要求「列 → 字节 → 列」是
    /// 恒等的（否则连按 ↓ 光标会一格一格向右漂）。所以这里取**第一个起始列
    /// ≥ `col` 的字符起点**；列落在宽字符中间时取那个字符的起点。
    pub fn rel_at_column_in(&self, from: u32, to: u32, col: u32) -> u32 {
        let a = from.min(self.text_len());
        let b = to.min(self.text_len()).max(a);
        let mut screen = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            let o = off as u32;
            if o < a {
                continue;
            }
            if o >= b {
                break;
            }
            let adv = advance_of(ch, screen);
            if adv == 0 {
                continue;
            }
            if screen + adv > col {
                return o;
            }
            screen += adv;
        }
        b
    }

    /// 行内字节偏移 → 逻辑列（上下移动保列用的那个）。
    pub fn target_of_rel(&self, rel: u32) -> u32 {
        let mut t = 0u32;
        for (off, _) in chars_with_offsets(&self.text) {
            if off >= rel as usize {
                break;
            }
            t += 1;
        }
        t
    }

    /// 逻辑列 → 行内字节偏移（超出本行字符数时落到行尾 —— **不是行首**）。
    pub fn rel_of_target(&self, target: u32) -> u32 {
        let mut off = 0usize;
        for (i, (o, ch)) in chars_with_offsets(&self.text).into_iter().enumerate() {
            if i as u32 >= target {
                break;
            }
            off = o + ch.len_utf8();
        }
        off as u32
    }

    /// 逻辑列 → 屏幕列。
    #[cfg(test)]
    pub fn column_of_target(&self, target: u32) -> u32 {
        self.column_of_rel(self.rel_of_target(target))
    }

    /// **阶段四 1.1c**：`text[from..to]` 这一段排出来占多少屏幕列。
    ///
    /// Tab 从**这一段的第 0 列**重算制表位 —— 与 `TextView` 把续行按
    /// `layout_line(seg, 0, …)` 排版完全一致。若改用 [`column_of_rel`](Self::column_of_rel)
    /// 的整行列号，续行里 Tab 之后的字会与光标错开 1–3 列。
    pub fn column_in(&self, from: u32, to: u32) -> u32 {
        let a = from.min(self.text_len());
        let b = to.min(self.text_len()).max(a);
        let mut col = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            let o = off as u32;
            if o < a {
                continue;
            }
            // `to` 落在多字节字符中间时不把那个字符算进来（否则会把半个汉字
            // 解成替换字符，多出 1 列 —— 光标比字偏一格）。
            if o >= b {
                break;
            }
            col += advance_of(ch, col);
        }
        col
    }

    /// **阶段四 1.1c**：段内屏幕列 → 行内字节偏移（`[from, to)` 这一段）。
    ///
    /// 与 [`offset_at_column`](Self::offset_at_column) 同一条「宽字符落在哪一半」
    /// 规则，只是把坐标系换成段内（Tab 也从段首重算）。
    pub fn offset_in(&self, from: u32, to: u32, col: u32) -> u32 {
        let a = from.min(self.text_len());
        let b = to.min(self.text_len()).max(a);
        let mut screen = 0u32;
        for (off, ch) in chars_with_offsets(&self.text) {
            let o = off as u32;
            if o < a {
                continue;
            }
            if o >= b {
                break;
            }
            let adv = advance_of(ch, screen);
            if adv == 0 {
                continue;
            }
            let next = screen + adv;
            if col < next {
                return if col < screen + adv / 2 {
                    o
                } else {
                    o + ch.len_utf8() as u32
                };
            }
            screen = next;
        }
        b
    }

    /// 行内容的字节长度。
    pub fn text_len(&self) -> u32 {
        self.text.len() as u32
    }

    /// 这一行行尾之后的位置（= 下一个行首；文件尾时 = 文件长度）。
    pub fn end_after_eol(&self) -> u64 {
        self.start.unwrap_or(0) + self.text_len() as u64 + u64::from(self.eol_len)
    }

    /// 行内容的最后一个字节位置（`End` 的落点）。
    pub fn end_of_text(&self) -> u64 {
        self.start.unwrap_or(0) + self.text_len() as u64
    }
}

/// 从行首偏移 + 一窗字节构造 [`Row`]（只取这一窗里的**第一行**）。
pub fn row_from_bytes(start: u64, bytes: &[u8], doc_len: u64) -> Row {
    row_from(start, bytes, doc_len)
}

fn row_from(start: u64, bytes: &[u8], doc_len: u64) -> Row {
    let mut end = bytes.len();
    let mut eol_len = 0u32;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            end = i;
            eol_len = 1;
            break;
        }
        if b == b'\r' {
            end = i;
            eol_len = if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
            break;
        }
    }
    // 「读到文件尾」= 这一窗没有覆盖到行尾之外还有内容。
    let window_covers_rest = start + bytes.len() as u64 >= doc_len;
    let eof = eol_len == 0 && window_covers_rest;
    Row {
        start: Some(start),
        eol_len,
        eof,
        text: bytes[..end].to_vec(),
    }
}

// ── 字节来源 ────────────────────────────────────────────────────────────

/// 光标一次要读的字节来源（由 `editor::DocSource` 用 `Document` 实现）。
///
/// 这五个方法就是光标路径的**全部**数据需求：多一个都不行 —— 每多一个方法，
/// 就多一处「有人顺手在这里扫全文」的机会。
pub trait TextSource {
    /// 文档字节数。
    fn len(&self) -> u64;
    /// 字节偏移 → 行号（0 基）。
    fn line_of(&mut self, offset: u64) -> Option<u64>;
    /// 行号（0 基）→ 行首字节偏移。
    fn line_start(&mut self, line: u64) -> Option<u64>;
    /// 读 `[offset, offset + want)`；**实现方负责钳到 [`ROW_READ`]**。
    fn read(&mut self, offset: u64, want: u32) -> Vec<u8>;
    /// 文档总行数。
    fn total_lines(&mut self) -> u64;

    /// 这一行的内容（**最多读一窗**）。
    fn row_at(&mut self, line: u64) -> Row {
        let Some(start) = self.line_start(line) else {
            return Row::default();
        };
        let doc_len = self.len();
        let want = doc_len.saturating_sub(start).min(u64::from(ROW_READ)) as u32;
        let bytes = self.read(start, want);
        row_from(start, &bytes, doc_len)
    }

    /// **A04**：这一行文本的**真实**结束偏移（不含行尾；文件尾时 = 文件长度）。
    ///
    /// `row_at` 只读一窗（[`ROW_READ`]），所以 `Row::end_of_text()` 对超过 64 KiB
    /// 的行只是「窗口末尾」。`End`、跨行退格等必须用这个函数；它按窗口扫到行尾，
    /// 只在这些**低频**动作上付线性代价。
    fn line_text_end(&mut self, line: u64) -> Option<u64> {
        let start = self.line_start(line)?;
        let len = self.len();
        let mut pos = start;
        loop {
            let want = len.saturating_sub(pos).min(u64::from(ROW_READ)) as u32;
            if want == 0 {
                return Some(pos);
            }
            let bytes = self.read(pos, want);
            if bytes.is_empty() {
                return Some(pos);
            }
            if let Some(i) = bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
                return Some(pos + i as u64);
            }
            pos += bytes.len() as u64;
            if pos >= len {
                return Some(len);
            }
        }
    }

    /// **A04**：这一行行尾之后的位置（含 CRLF 两字节；文件尾时 = 文件长度）。
    fn line_after_eol(&mut self, line: u64) -> Option<u64> {
        let end = self.line_text_end(line)?;
        let bytes = self.read(end, 2);
        match bytes.first() {
            Some(b'\r') if bytes.get(1) == Some(&b'\n') => Some(end + 2),
            Some(b'\r') | Some(b'\n') => Some(end + 1),
            _ => Some(end),
        }
    }

    /// **A04**：`head` 左边那个字符的起点；不越过 `floor`。
    ///
    /// 只读 `head` 前最多 4 个字节（UTF-8 单字符最长 4 字节），所以与行有多长无关。
    /// 光标在行首时返回 `floor`。
    fn prev_char_offset(&mut self, floor: u64, head: u64) -> Option<u64> {
        if head <= floor {
            return None;
        }
        let from = head.saturating_sub(4).max(floor);
        let bytes = self.read(from, (head - from) as u32);
        let mut best = None;
        for (off, _ch) in chars_with_offsets(&bytes) {
            let p = from + off as u64;
            if p < head {
                best = Some(p);
            }
        }
        best.or(Some(floor))
    }
}

// ── 光标 ────────────────────────────────────────────────────────────────

/// 一次移动的语义（`app.rs` 把按键翻译成它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// 左移一个字符（跨行回到上一行行尾）。
    CharLeft,
    /// 右移一个字符（跨行进入下一行行首）。
    CharRight,
    /// 上移一行（**保列**）。
    LineUp,
    /// 下移一行（**保列**）。
    LineDown,
    /// 到上一个词首（`Ctrl+←`）。
    WordLeft,
    /// 到下一个词首（`Ctrl+→`）。
    WordRight,
    /// 行首。
    #[cfg_attr(not(test), allow(dead_code))]
    LineStart,
    /// **D10**：智能行首 —— 先到首个非空白字符；已在那儿则到第 0 列。
    LineStartSmart,
    /// 行尾。
    LineEnd,
    /// 文档首。
    DocStart,
    /// 文档末。
    DocEnd,
    /// 上一屏（**等价于 N 次** [`Motion::LineUp`]，见 [`motion_sequence`]）。
    PageUp,
    /// 下一屏。
    PageDown,
}

/// 选区语义：移动还是扩选（`Shift` 按住）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    /// 收拢选区（`anchor` 跟着 `head` 走）。
    Move,
    /// 保持 `anchor`，只动 `head`。
    Extend,
}

/// 鼠标一次动作的粒度（由 `app.rs` 数点击次数决定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    /// 单个字符（单击 / 拖动）。
    Char,
    /// 一个词（双击）。
    Word,
    /// 整行含行尾（三击）。
    Line,
}

/// 光标：`anchor` 是不动的那一头，`head` 是会动的那一头。
///
/// # 为什么是「两个偏移」而不是「一个偏移 + 一个可选的选区」
///
/// 「选区」在编辑器里就是 `head != anchor`，没有别的状态。把「有没有选区」单独存
/// 一个布尔值，就必然出现「布尔说没有、两个偏移却不相等」的时刻 —— 那类 bug 全部
/// 集中在「选区被清空」的几条路径上。这里让不变量变成
/// **有选区 ⟺ `head != anchor`**，没有第二处可以出错。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caret {
    /// 不动的那一头（字节偏移）。
    pub anchor: u64,
    /// 会动的那一头（字节偏移）—— 光标画在这里。
    pub head: u64,
    /// **保列**用的目标逻辑列。`None` = 下一次上下移动时取当前行的列。
    ///
    /// 为什么要有它：连续按 5 次 `↓` 穿过一条只有 3 个字符的行时，若每次都按
    /// 「当前列」算，光标会被那条短行永久「吃掉」列数。保留目标列之后，上下移动
    /// 只受目标列与目标行长两者影响 —— 与所有主流编辑器一致。
    pub goal: Option<u32>,
}

impl Caret {
    /// 新光标（在 `offset` 处，无选区）。
    pub const fn at(offset: u64) -> Self {
        Self {
            anchor: offset,
            head: offset,
            goal: None,
        }
    }

    /// 有选区吗（不变量：⟺ 两头不等）。
    pub const fn has_selection(&self) -> bool {
        self.anchor != self.head
    }

    /// 选区最小偏移。
    pub const fn start(&self) -> u64 {
        if self.anchor < self.head {
            self.anchor
        } else {
            self.head
        }
    }

    /// 选区最大偏移。
    pub const fn end(&self) -> u64 {
        if self.anchor < self.head {
            self.head
        } else {
            self.anchor
        }
    }

    /// 选区覆盖的字节数。
    pub const fn selection_len(&self) -> u64 {
        self.end() - self.start()
    }

    /// 把两头都夹进 `[0, len]`。
    ///
    /// 为什么必须有：编辑之后文档可能变短，旧偏移越界；`Document::insert` 会自己钳
    /// 偏移，但那会让「`head` 说在这里、实际插在别处」—— 于是下一次移动从头开始漂。
    pub fn clamp(&mut self, len: u64) {
        self.anchor = self.anchor.min(len);
        self.head = self.head.min(len);
    }

    /// 选区样式（只按 `head` 与 `anchor` 的顺序推断）。
    pub fn selection(&self) -> Option<(u64, u64)> {
        self.has_selection().then(|| (self.start(), self.end()))
    }
}

/// **批次 4.2**：这一屏上「相邻的可见行」是哪几个缓冲行。
///
/// # 为什么光标层需要它（而不是在 `move_caret` 里查折叠状态）
///
/// `move_caret` 的全部纵向移动都归结为一句话：**目标行 = 当前行 ± 1**。折叠让
/// 「下一行」可能不是 `line + 1`（中间那 500 行被藏了），于是只有两个选择：
///
/// 1. 让 `caret` 认识折叠 —— 那本模块就要依赖 `fold`（进而依赖 `outline`），
///    而它现在连 `Document` 之外的东西都不认识；
/// 2. 把「哪些行算相邻」作为**参数**传进来 —— 本模块的算法一字不改。
///
/// 选 2。默认值 [`Page::Contiguous`] 是「就是 `top, top+1, …`」，而它在
/// `move_caret` 里走的分支与 4.1 **逐字相同**（`adjacent_line` 的那一行），
/// 于是「不折叠时等价」在类型上就成立，而不是靠测试碰巧通过。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Page {
    /// 没有折叠（或调用方不关心）：第 k 行就是 `top + k`。
    #[default]
    Contiguous,
    /// 这一屏的可见缓冲行（升序、互不相同）。`Vec` 按屏长（几十项），
    /// 所以它是调用方每屏摊一次、`move_caret` 只读它。
    Visible(Vec<u64>),
    /// **阶段四 1.1c**：这一屏的**视觉行**表（软换行开着、且没有折叠）。
    ///
    /// 上下移动的语义变成「相邻视觉行」：从一条长行的第 0 段按 ↓ 会落到第 1 段，
    /// 而不是直接跳到下一缓冲行。保的是**段内屏幕列**（不是逻辑字符列）。
    Visual(Vec<VisualRow>),
}

/// 一屏里的一个视觉行（`caret` 需要的最小信息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualRow {
    /// 缓冲行号。
    pub line: u64,
    /// 段在缓冲行内的字节区间。
    pub seg_start: u32,
    /// 段终点（不含）。
    pub seg_end: u32,
    /// 段序号（同一缓冲行的第几段，0 起）。
    pub seg_index: u32,
    /// 段起点在缓冲行内的屏幕列。
    pub start_col: u32,
    /// 这一段自己的屏幕列数。
    pub columns: u32,
}

impl VisualRow {
    /// 从 `TextView` 的排版结果建表；**没有续行时返回 `None`**（保持旧路径）。
    pub fn rows_from(rows: &[RenderedRow]) -> Option<Vec<VisualRow>> {
        if !rows.iter().any(|r| r.seg_index > 0) {
            return None;
        }
        Some(
            rows.iter()
                .map(|r| VisualRow {
                    line: r.line_no,
                    seg_start: r.seg.start,
                    seg_end: r.seg.end,
                    seg_index: r.seg_index,
                    start_col: r.start_col,
                    columns: r.line.columns,
                })
                .collect(),
        )
    }
}

impl Page {
    /// 这张表是「连续的 `top..top+n`」吗（`Page::Contiguous` 的判据）。
    ///
    /// 生产路径用不到它（调用方构造时就知道是哪个变体）；留着它是为了让
    /// 「不折叠时走的是哪一支」在测试里可以**直接断言**，而不是靠两次输出相等
    /// 去猜（后者在被测代码两侧同时错的时候会假绿）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_contiguous(&self) -> bool {
        matches!(self, Page::Contiguous)
    }
}

/// 一次移动：`caret` → 新 `caret`。
///
/// # 为什么这个函数不拆成十二条
///
/// 十二条 `Motion` 里有九条共享同一件事：**先确定目标行、再按整行定位、最后夹进
/// 文档尾部的一个合法位置**。拆成十二个小函数会让那九份「行尾特殊处理」各自漂移，
/// 而它们正是历史上最容易错的几行（末行无行尾、CRLF 占 2 字节、
/// `offset_of_line` 对最后一行之后返回越界偏移）。
///
/// `PageUp/PageDown` **不在这里自己算行数**：`caret` 不知道窗口多大，
/// 由调用方先经 [`motion_sequence`] 展开成 N 次 `LineUp/LineDown`。
pub fn move_caret(
    src: &mut dyn TextSource,
    caret: Caret,
    motion: Motion,
    select: Select,
    page: &Page,
) -> Caret {
    let len = src.len();
    let mut c = caret;
    c.clamp(len);

    // 这两个是**唯一**不需要「这是第几行」的移动。
    if motion == Motion::DocStart {
        return write_head(c, 0, select);
    }
    if motion == Motion::DocEnd {
        return write_head(c, len, select);
    }

    let head = c.head;
    let Some(line) = src.line_of(head) else {
        // 读不出行号（I/O 失败）：不猜，保持原样。宁可光标不动，也不要跳到一个错位置。
        return c;
    };
    let total = src.total_lines().max(1);
    let row = src.row_at(line);
    let rel = head.saturating_sub(row.start.unwrap_or(head)) as u32;

    // 上下移动的第一件事：确定「保列」的目标列。已有 `goal` 就沿用（连续上下移动），
    // 否则取当前行的列（第一次上下移动）。
    //
    // **1.1c**：`Page::Visual` 下保的是**段内屏幕列**（视觉 x），不是逻辑字符列 ——
    // 续行的 Tab 会重算制表位，用逻辑列会让光标在折行边界处左右漂。
    let visual_goal = match page {
        Page::Visual(rows) => visual_goal_of(rows, &row, line, rel),
        _ => None,
    };
    let goal = match (page, visual_goal) {
        (Page::Visual(_), Some(g)) => c.goal.unwrap_or(g),
        _ => c.goal.unwrap_or_else(|| row.target_of_rel(rel)),
    };
    let vertical = matches!(
        motion,
        Motion::LineUp | Motion::LineDown | Motion::PageUp | Motion::PageDown
    );

    let out = match motion {
        Motion::CharLeft => write_head(c, char_left(src, &row, head, line), select),
        Motion::CharRight => write_head(c, next_char(src, &row, head, line, total), select),
        Motion::LineStart => write_head(c, row.start.unwrap_or(head), select),
        Motion::LineStartSmart => {
            let start = row.start.unwrap_or(head);
            let indent = row
                .text
                .iter()
                .position(|b| *b != b' ' && *b != b'\t')
                .unwrap_or(row.text.len()) as u64;
            let first = start + indent;
            write_head(c, if head == first { start } else { first }, select)
        }
        Motion::LineEnd => write_head(c, real_line_end(src, &row, line, len), select),
        Motion::WordLeft => write_head(c, word_left(src, &row, head, line), select),
        Motion::WordRight => write_head(c, word_right(src, &row, head, line, total), select),
        Motion::LineUp | Motion::LineDown => {
            let delta: i64 = if motion == Motion::LineUp { -1 } else { 1 };
            let target = match vertical_target(src, line, rel, delta, goal, page) {
                Some(off) => off,
                None => {
                    // 已在第一行/最后一行：退化成「到行首/行尾」（与主流编辑器一致）。
                    if delta < 0 {
                        row.start.unwrap_or(head)
                    } else {
                        real_line_end(src, &row, line, len)
                    }
                }
            };
            write_head(c, target, select)
        }
        Motion::PageUp | Motion::PageDown => {
            // 独立调用（没经 `motion_sequence`）：按一行处理，**不假装知道一屏几行**。
            let delta: i64 = if motion == Motion::PageUp { -1 } else { 1 };
            let target = vertical_target(src, line, rel, delta, goal, page)
                .unwrap_or_else(|| real_line_end(src, &row, line, len));
            write_head(c, target, select)
        }
        Motion::DocStart | Motion::DocEnd => unreachable!("已在上面提前返回"),
    };
    // 目标列只在**纵向移动**里保留：左右移动与 Home/End 之后，下一次上下移动
    // 应当从「新的这一列」起算，否则光标会莫名其妙地跳回上一次的列。
    Caret {
        goal: if vertical { Some(goal) } else { None },
        ..out
    }
}

/// **A04**：真实行尾（超长行也正确）；查不出行尾时退回一窗内的末尾。
fn real_line_end(src: &mut dyn TextSource, row: &Row, line: u64, len: u64) -> u64 {
    src.line_text_end(line)
        .unwrap_or_else(|| row.end_of_text())
        .min(len)
}

/// 移动的收尾：写 `head`，按 `Select` 决定 `anchor`。
fn write_head(mut c: Caret, target: u64, select: Select) -> Caret {
    c.head = target;
    if select == Select::Move {
        c.anchor = target;
    }
    c.goal = None;
    c
}

/// 目标行 + 逻辑列 → 字节偏移（**保列的核心**）。
///
/// 目标行比目标列还短时落到**行尾**，不是行首 —— 这是需求点名的语义。
/// `None` = 目标行不存在（已经越过文档首尾）。
///
/// # 批次 4.2：`page` 参数只影响**目标行号**，不影响别的
///
/// `Page::Contiguous`（缺省）时目标行就是 `line ± 1` —— 与 4.1 那一行**逐字相同**；
/// `Page::Visible(…)` 时查表取「这一屏上的相邻行」（折叠之后它可能差 500 行）。
/// 「保列」那条路（`rel_of_target(goal)`）两边完全一样：折叠改变的是**哪一行**，
/// 不是**行内哪一列**。
fn offset_in_adjacent_line(
    src: &mut dyn TextSource,
    line: u64,
    delta: i64,
    goal: u32,
    page: &Page,
) -> Option<u64> {
    let total = src.total_lines().max(1);
    let target_line = match page {
        // 折叠的入口：问「这一屏上我旁边那个可见行是谁」。
        Page::Visible(rows) => {
            if delta < 0 {
                adjacent_in_page(rows, line, false)?
            } else {
                let l = adjacent_in_page(rows, line, true)?;
                if l >= total {
                    return None;
                }
                l
            }
        }
        // `Visual` 是软换行的入口；能走到这里说明「光标不在视觉行表里」——
        // 退回按缓冲行移动（不假装能定位到段）。
        Page::Contiguous | Page::Visual(_) => {
            if delta < 0 {
                // `delta` 是 −1（`LineUp`）；`unsigned_abs` 把它变成 1。
                line.checked_sub(delta.unsigned_abs())?
            } else {
                let l = line.checked_add(delta as u64)?;
                if l >= total {
                    return None;
                }
                l
            }
        }
    };
    let row = src.row_at(target_line);
    let start = row.start?;
    Some(start + u64::from(row.rel_of_target(goal)))
}

/// 当前光标落在视觉行表的第几行（`None` = 不在表里）。
fn visual_position_of(rows: &[VisualRow], line: u64, rel: u32) -> Option<usize> {
    let mut last = None;
    for (i, r) in rows.iter().enumerate() {
        if r.line != line {
            continue;
        }
        last = Some(i);
        // 段边界属于下一段（与 `visual::Map::row_of` 同一条规则）。
        if rel < r.seg_end {
            return Some(i);
        }
    }
    last
}

/// 段内屏幕列（视觉 x）：`[seg_start, rel)` 排出来的列数。
fn visual_goal_of(rows: &[VisualRow], row: &Row, line: u64, rel: u32) -> Option<u32> {
    let i = visual_position_of(rows, line, rel)?;
    Some(row.column_in(rows[i].seg_start, rel))
}

/// 上下移动的目标（视觉行版优先，表里找不到时退回缓冲行）。
fn vertical_target(
    src: &mut dyn TextSource,
    line: u64,
    rel: u32,
    delta: i64,
    goal: u32,
    page: &Page,
) -> Option<u64> {
    if let Page::Visual(rows) = page {
        if let Some(i) = visual_position_of(rows, line, rel) {
            let target = i as i64 + delta;
            if target < 0 || target as usize >= rows.len() {
                // 表尾之外：调用方按「到行首/行尾」处理，不猜。
                return None;
            }
            let t = &rows[target as usize];
            let trow = src.row_at(t.line);
            let start = trow.start?;
            let r = trow.rel_at_column_in(t.seg_start, t.seg_end, goal);
            return Some(start + u64::from(r));
        }
    }
    offset_in_adjacent_line(src, line, delta, goal, page)
}

/// 在一屏的可见行表里找 `line` 的相邻项。
///
/// # 三种情形，语义各不相同
///
/// | 情形 | 结果 | 为什么 |
/// |---|---|---|
/// | `line` 在表里 | 表里的前/后一项 | 正常情形 |
/// | `line` **不在**表里（光标在视口外，表格按视口顶摊的）| 落到表的第一项 / 最后一项 | 「落到视口边缘那一行」与 `Grid::scroll_for` 同一条纪律：不猜 |
/// | 表里没有前/后一项 | `None` | 调用方退化成「到行首/行尾」（原有行为）|
fn adjacent_in_page(rows: &[u64], line: u64, down: bool) -> Option<u64> {
    // 单调升序，一次二分。`line` 不在表里时 `i` 是「第一个 ≥ line 的位置」。
    let i = rows.partition_point(|r| *r < line);
    if down {
        match rows.get(i) {
            // `line` 在表里（`rows[i] == line`）→ 取下一项。
            Some(r) if *r == line => rows.get(i + 1).copied(),
            // `line` 不在表里 → 取第一个比它大的可见行（它就是「下一屏的第一行」）。
            Some(r) => Some(*r),
            // 已经超出表尾：交给调用方按「最后一行」处理。
            None => None,
        }
    } else {
        match rows.get(i) {
            // `line` 在表里 → 取前一项。
            Some(r) if *r == line => i.checked_sub(1).map(|j| rows[j]),
            // `line` 不在表里 → 取最后一个比它小的可见行。
            _ => i.checked_sub(1).map(|j| rows[j]),
        }
    }
}

/// 行内左移一个字符（回退到前一个字符边界）。
///
/// 跨行落在**上一行行内容的最后一个字节**（不含行尾）：让光标落在 CRLF 里是一个
/// 「写在文件里、用户看不见」的位置，那种位置会让「按 End 再按 →」看起来毫无反应。
fn prev_char(src: &mut dyn TextSource, row: &Row, head: u64) -> u64 {
    let start = row.start.unwrap_or(head);
    if head <= start {
        return start;
    }
    // **A04**：不再只从 `row.text`（≤ 64 KiB）里找。读 head 前最多 4 字节，
    // 超长行上与行长无关；`floor = start` 防止跨到上一行。
    src.prev_char_offset(start, head).unwrap_or(start)
}

/// 左移一个字符（跨行回到上一行行尾；已在文档首时返回 `head` 本身）。
///
/// # `line` 与「`head` 在行首」的两个来源
///
/// `head == row.start` 有两种情况：**在行首**（跨行），或**文档为空**（`start` 与
/// `head` 都是 0，没有上一行可去）。第一种要跨行，第二种必须原地不动 ——
/// 判据用 `line > 0`，所以空文档（`total_lines == 0`）那条路不会误判。
/// 这个区分写在这里，因为它是「按 ← 时光标莫名跳走」的唯一来源。
fn char_left(src: &mut dyn TextSource, row: &Row, head: u64, line: u64) -> u64 {
    let start = row.start.unwrap_or(head);
    if head > start {
        return prev_char(src, row, head);
    }
    if line == 0 {
        return head;
    }
    // **A04**：上一行也可能是 > 64 KiB 的超长行；不能用被截断的 row.text。
    src.line_text_end(line - 1)
        .unwrap_or_else(|| src.row_at(line - 1).end_of_text())
}

/// 右移一个字符（跨行进入下一行行首 —— **跳过行尾字节**）。
fn next_char(src: &mut dyn TextSource, row: &Row, head: u64, line: u64, total: u64) -> u64 {
    let start = row.start.unwrap_or(head);
    let rel = (head - start) as u32;
    if (rel as usize) < row.text.len() {
        for (off, ch) in chars_with_offsets(&row.text) {
            if off >= rel as usize {
                return start + (off + ch.len_utf8()) as u64;
            }
        }
        return start + u64::from(rel);
    }
    // **A04**：一窗之外。先看 head 处到底有没有字节；有就前进一个字符。
    // 这里**不能**先 `row.eof`：超长行的一窗之外仍然有内容，而 `row.eof` 为假。
    let bytes = src.read(head, 4);
    if bytes.is_empty() {
        // 文件尾。
        return head;
    }
    if bytes[0] == b'\r' || bytes[0] == b'\n' {
        // 行尾：跳过 EOL，落在下一行行首；最后一行则停在行尾。
        if line + 1 >= total {
            return src.line_text_end(line).unwrap_or(head);
        }
        return src.line_after_eol(line).unwrap_or(head);
    }
    match chars_with_offsets(&bytes).first() {
        Some((off, ch)) if *off == 0 => head + ch.len_utf8() as u64,
        _ => head,
    }
}

/// 「词」的字符判定：字母数字与下划线算词内，其余（含 CJK）各自成词。
///
/// # 为什么 CJK 不按词跳
///
/// 中文没有空格分词。`Ctrl+→` 若按「连续非空白」算，在一条中文句子上会一次跳到
/// 句末 —— 那等于什么都没做。把每个汉字当作一个词，`Ctrl+→` 就退化成「跳一个字」，
/// 与 VS Code 在中文上的实际观感一致（它靠 ICU 分词，本阶段不引 ICU）。
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// 到上一个词首。
fn word_left(src: &mut dyn TextSource, row: &Row, head: u64, line: u64) -> u64 {
    let start = row.start.unwrap_or(head);
    if head <= start {
        if line == 0 {
            return head;
        }
        return src
            .line_text_end(line - 1)
            .unwrap_or_else(|| src.row_at(line - 1).end_of_text());
    }
    // 先退一格（跳过 `head` 左边那个字符自己的位置），再从那里往回找词首。
    // 不先退这一格的话，「从词中间按 Ctrl+←」会原地不动（当前位置本身就是一个边界）。
    let at = prev_char(src, row, head);
    let at_rel = (at - start) as u32;
    let chars = chars_with_offsets(&row.text);
    // 目标：≤ `at_rel` 的最右一个「词首」。
    //
    // # 为什么「行尾」也算一个词首
    //
    // `at_rel == 行内容长度`（光标在行尾按 `Ctrl+←`）时没有任何字符的起点等于它。
    // 若只扫「起点 ≤ at_rel」的字符，`中文测试|` 会一路扫到第一个汉字就停不下
    // （相邻汉字词性相同，永远不构成边界），于是 `Ctrl+←` 直接跳到行首 ——
    // `word_moves_treat_each_cjk_character_as_a_word` 抓到的就是这个。
    // 把「行尾」显式当成一个边界即可：落点是行尾之前那个字符的起点。
    let mut best = if at_rel >= row.text_len() {
        // 行尾：最后一个字符的起点（空行则 0）。
        chars.last().map(|&(o, _)| o as u32).unwrap_or(0)
    } else {
        0
    };
    for i in 0..chars.len() {
        let p = chars[i].0 as u32;
        if p > at_rel {
            break;
        }
        let cur = is_word_char(chars[i].1);
        let prev_kind = if i == 0 {
            !cur // 行首永远是一个边界
        } else {
            is_word_char(chars[i - 1].1)
        };
        if cur != prev_kind {
            best = p;
        }
    }
    start + u64::from(best)
}

/// 到下一个词首。
///
/// # 两条 canon（都来自被单测抓到的 bug）
///
/// 1. **必须真的往前走一格**。若只找「`rel` 处及之后的第一个词边界」，那么在词首按
///    `Ctrl+→` 会原地不动（当前位置本身就是一个边界）。
/// 2. **「走一格」是「跳过 `rel` 所在的那个字符」**，不是「跳到下一个字符」。
///    后者会让 `Ctrl+→` 一次吃两个字符 —— 在「一个汉字一个词」的行上，表现为
///    `中文测试` 按一次就跑到行尾（`word_moves_treat_each_cjk_character_as_a_word`
///    钉住了这一条）。
fn word_right(src: &mut dyn TextSource, row: &Row, head: u64, line: u64, total: u64) -> u64 {
    let start = row.start.unwrap_or(head);
    let rel = (head - start) as u32;
    let chars = chars_with_offsets(&row.text);
    // 第 1 步：找到 `rel` 所在的那个字符，并把光标挪到它**之后**。
    let Some(at) = chars.iter().position(|&(o, _)| o as u32 >= rel) else {
        // 一窗之外 / 行尾：先看真实行尾。仍在行内就前进一个字符（至少不原地卡住）；
        // 到行尾则跨行。
        let line_end = src.line_text_end(line).unwrap_or_else(|| row.end_of_text());
        if head < line_end {
            return next_char(src, row, head, line, total);
        }
        if line + 1 >= total {
            return line_end;
        }
        return src.line_after_eol(line).unwrap_or(head);
    };
    let after = chars[at].0 as u32 + chars[at].1.len_utf8() as u32;
    // 第 2 步：从 `after` 起找第一个「词性变了」的边界。
    for i in at + 1..chars.len() {
        let p = chars[i].0 as u32;
        if is_word_char(chars[i].1) != is_word_char(chars[i - 1].1) {
            return start + u64::from(p);
        }
    }
    if after as u64 >= row.text_len() as u64 {
        // 一窗之外还有内容：至少前进一个字符，不能停在窗口末尾。
        let line_end = src.line_text_end(line).unwrap_or_else(|| row.end_of_text());
        if start + u64::from(after) < line_end {
            return next_char(src, row, head, line, total);
        }
    }
    start + u64::from(after).max(u64::from(rel))
}

// ── 网格（视口内）──────────────────────────────────────────────────────

/// 光标所在的视口网格：顶行 + 一屏几行 + 一屏几列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    /// 视口顶行的行号（0 基）。
    pub top_line: u64,
    /// 一屏几行。
    pub page_rows: usize,
    /// 一屏几列（排版宽度）。
    pub columns: u32,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            top_line: 0,
            page_rows: 1,
            columns: 400,
        }
    }
}

impl Grid {
    /// 视口能显示的行数（至少 1）。
    pub fn rows(&self) -> u64 {
        self.page_rows.max(1) as u64
    }

    /// 某行相对视口顶行的行号（`None` = 不在视口里）。
    ///
    /// **1.1c** 起生产路径走视觉行映射（`caret_rect_in` / `selection_rows_in`）。
    /// 这个方法保留为**不换行时的参照实现**，由等价性测试逐值对拍。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn row_in_view(&self, line: u64) -> Option<usize> {
        let rel = line.checked_sub(self.top_line)?;
        (rel < self.rows()).then_some(rel as usize)
    }

    /// 视口最后一行（含）。
    pub fn last_line(&self) -> u64 {
        self.top_line.saturating_add(self.rows() - 1)
    }

    /// 让 `line` 可见所需的新 `top_line`（已可见时 `None`，**不产生任何滚动**）。
    ///
    /// 只滚「刚好够」：光标移到视口外一行时把它滚到视口边缘，而不是居中 ——
    /// 居中会让每次越界移动都跳一大截。`scrolloff` 余量属于 P5 的选项。
    pub fn scroll_for(&self, line: u64) -> Option<u64> {
        if line < self.top_line {
            return Some(line);
        }
        if line > self.last_line() {
            return Some(line.saturating_sub(self.rows() - 1));
        }
        None
    }

    /// 鼠标 y（相对正文区顶，像素）→ 行号。
    ///
    /// `y` 与 `line_height` 都是**物理像素**；`y < 0`（点在正文区上方）夹到顶行。
    /// 超出视口底部的 `y` 夹到最后一行 —— 拖动选择时鼠标跑到窗口外是常事，
    /// 那时「什么都不做」比「跳到文件末尾」更糟。
    pub fn line_at_y(&self, y: i32, line_height: i32) -> u64 {
        if line_height <= 0 {
            return self.top_line;
        }
        let rel = (y.max(0) / line_height) as u64;
        self.top_line.saturating_add(rel.min(self.rows() - 1))
    }

    /// 鼠标 x（相对正文**文字左缘**，像素）→ 屏幕列。
    pub fn column_at_x(&self, x: i32, char_width: i32) -> u32 {
        if char_width <= 0 || x <= 0 {
            return 0;
        }
        ((x / char_width) as u32).min(self.columns)
    }

    /// 屏幕列 → 像素 x（相对正文文字左缘）。
    ///
    /// 与 [`row_in_view`](Self::row_in_view) 同一条：1.1c 之后只作为等价性测试的
    /// 参照实现保留。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn x_of_column(&self, col: u32, char_width: i32) -> i32 {
        (col.min(self.columns) as i32).saturating_mul(char_width.max(1))
    }
}

// ── 鼠标命中 ────────────────────────────────────────────────────────────

/// 鼠标命中：像素 (x, y) → 光标，并按 `granularity` 扩展成词/行选区。
///
/// `x` 与 `y` 都必须是**已经扣掉正文左上内边距**的量（`app.rs` 从 `FrameStats` 拿到
/// 行高/字宽/行号槽宽之后扣）。`caret` 这一层不碰 GDI，所以它不知道内边距。
pub fn hit_test(
    src: &mut dyn TextSource,
    grid: &Grid,
    x: i32,
    y: i32,
    char_width: i32,
    line_height: i32,
    granularity: Granularity,
) -> Caret {
    let line = grid.line_at_y(y, line_height);
    let col = grid.column_at_x(x, char_width);
    let row = src.row_at(line);
    let Some(_start) = row.start else {
        return Caret::at(0);
    };
    let rel = row.offset_at_column(col);
    caret_at_line_rel(src, line, rel, granularity)
}

/// **阶段四 1.1c**：`(行, 行内字节)` → 光标，并按 `granularity` 扩成词/行。
///
/// 旧 [`hit_test`] 与新 [`hit_test_in`] 共用这一段 —— 像素 → 字节只有一处实现，
/// 两种网格（缓冲行 / 视觉行）只在「怎么找到那一行、那一列」上不同。
fn caret_at_line_rel(
    src: &mut dyn TextSource,
    line: u64,
    rel: u32,
    granularity: Granularity,
) -> Caret {
    let row = src.row_at(line);
    let Some(start) = row.start else {
        return Caret::at(0);
    };
    let rel = rel.min(row.text_len());
    match granularity {
        Granularity::Char => Caret::at(start + u64::from(rel)),
        Granularity::Word => {
            let (a, b) = word_span(&row, rel);
            Caret {
                anchor: start + u64::from(a),
                head: start + u64::from(b),
                goal: None,
            }
        }
        Granularity::Line => Caret {
            anchor: start,
            // 三击选整行**含行尾**：否则 Ctrl+X 剪掉一整行之后会留下一串空行，
            // 而用户三击之后期望的是「这一行没了」。
            head: row.end_after_eol(),
            goal: None,
        },
    }
}

/// 一个词在行内的字节范围 `(起, 止)`（双击用）。双击空白时选**一整段空白**。
fn word_span(row: &Row, rel: u32) -> (u32, u32) {
    let chars = chars_with_offsets(&row.text);
    if chars.is_empty() {
        return (0, 0);
    }
    // 找 `rel` 落在哪个字符上：左边界取它自己，右边界取前一个。
    let mut idx = 0usize;
    for (i, (off, _)) in chars.iter().enumerate() {
        if *off as u32 <= rel {
            idx = i;
        } else {
            break;
        }
    }
    let kind = is_word_char(chars[idx].1);
    let mut lo = idx;
    while lo > 0 && is_word_char(chars[lo - 1].1) == kind {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < chars.len() && is_word_char(chars[hi + 1].1) == kind {
        hi += 1;
    }
    let a = chars[lo].0 as u32;
    let b = (chars[hi].0 + chars[hi].1.len_utf8()) as u32;
    (a, b)
}

/// `offset` 所在的词（或空白段）在文档里的字节区间；空白 / 空行给 `None`。
///
/// 多光标「选中所有匹配 / 跳过一处」用它：有选区时用选区，没有选区时用光标下的
/// 词。`word_span` 的口径与双击选词**同一个函数**，所以两条路的边界不会分叉。
pub fn word_span_at(src: &mut dyn TextSource, offset: u64) -> Option<(u64, u64)> {
    let (start, end) = word_or_space_span_at(src, offset)?;
    let line = src.line_of(start)?;
    let row = src.row_at(line);
    let first = std::str::from_utf8(&row.text[(start - row.start?) as usize..])
        .ok()
        .and_then(|s| s.chars().next());
    first.is_some_and(is_word_char).then_some((start, end))
}

/// `offset` 所在的词**或空白段**在文档里的字节区间（双击选词用）。
///
/// 与 [`word_span_at`] 的唯一区别：空白段也算。`Ctrl+D` / `Ctrl+Shift+L` 不要
/// 空白（那里用 `word_span_at`），而双击空白选一整段空白是主流编辑器的行为。
pub fn word_or_space_span_at(src: &mut dyn TextSource, offset: u64) -> Option<(u64, u64)> {
    let line = src.line_of(offset)?;
    let row = src.row_at(line);
    let start = row.start?;
    let rel = offset.saturating_sub(start).min(row.text_len() as u64) as u32;
    let (a, b) = word_span(&row, rel);
    (a < b).then_some((start + a as u64, start + b as u64))
}

// ── 输出：像素矩形 ──────────────────────────────────────────────────────

/// 光标矩形，**相对正文区左上角**：`(x, y, 宽, 高)`。
///
/// 这是「字节 → 像素」那条链的最后一环。返回 `None` 表示光标不在视口里
/// （正常情况下 `app.rs` 会先滚动到可见，走到 `None` 意味着那一帧不用画光标）。
///
/// **1.1c** 起生产路径是 [`caret_rect_in`]（视觉行版）；本函数保留为**不换行时
/// 的参照实现**，`unwrapped_visual_functions_match_the_buffer_line_versions`
/// 逐 offset 对拍两者。
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::type_complexity)]
pub fn caret_rect(
    src: &mut dyn TextSource,
    grid: &Grid,
    offset: u64,
    char_width: i32,
    line_height: i32,
) -> Option<(i32, i32, i32, i32)> {
    let line = src.line_of(offset)?;
    let rel_row = grid.row_in_view(line)? as i32;
    let row = src.row_at(line);
    let rel = offset.saturating_sub(row.start.unwrap_or(offset)) as u32;
    let col = row.column_of_rel(rel);
    let lh = line_height.max(1);
    let cw = char_width.max(1);
    Some((
        grid.x_of_column(col, cw),
        rel_row.saturating_mul(lh),
        // 光标 = 2 px 竖条（96 DPI 口径），按字宽等比缩放：200% 下 4 px。
        (cw / 4).max(2),
        lh,
    ))
}

/// **阶段四 1.1c**：鼠标命中（视觉行版）。`rows` 是 `Viewport::rows`。
///
/// 与 [`hit_test`] 的区别只有前半段：屏幕 y → 视觉行 → `(缓冲行, 段内列)`。
/// 「列 → 字节 → 词/行扩展」仍然走 [`caret_at_line_rel`] 那一条实现。
pub fn hit_test_in(
    src: &mut dyn TextSource,
    rows: &[RenderedRow],
    x: i32,
    y: i32,
    char_width: i32,
    line_height: i32,
    granularity: Granularity,
    page_rows: usize,
) -> Caret {
    let map = Map::new(rows);
    let Some(row) = map.row_at_y(y, line_height, page_rows) else {
        return Caret::at(0);
    };
    let Some(r) = map.at(row) else {
        return Caret::at(0);
    };
    let cw = char_width.max(1);
    let col_in = ((x.max(0) / cw) as u32).min(r.line.columns);
    let src_row = src.row_at(r.line_no);
    let Some(_start) = src_row.start else {
        return Caret::at(0);
    };
    let rel = src_row.offset_in(r.seg.start, r.seg.end, col_in);
    caret_at_line_rel(src, r.line_no, rel, granularity)
}

/// **阶段四 1.1c**：光标矩形（视觉行版）。
///
/// `rows` 来自 `Viewport::rows`。`page_rows` 之外的余量行不画光标（返回 `None`）——
/// 与 [`Grid::row_in_view`] 的「只认一屏」同一条纪律。
#[allow(clippy::type_complexity)]
pub fn caret_rect_in(
    src: &mut dyn TextSource,
    rows: &[RenderedRow],
    offset: u64,
    char_width: i32,
    line_height: i32,
    page_rows: usize,
    columns: u32,
) -> Option<(i32, i32, i32, i32)> {
    let map = Map::new(rows);
    let line = src.line_of(offset)?;
    let row = src.row_at(line);
    let start = row.start?;
    let rel = offset.saturating_sub(start) as u32;
    let visual = map.row_of(line, rel)?;
    if visual >= page_rows.max(1) {
        return None;
    }
    let r = map.at(visual)?;
    // 段内列：Tab 从这一段的第 0 列重算，与屏幕上的字形位置同一个口径。
    let col = row
        .column_in(r.seg.start, rel)
        .min(columns.max(1));
    let lh = line_height.max(1);
    let cw = char_width.max(1);
    Some((
        (col as i32).saturating_mul(cw),
        (visual as i32).saturating_mul(lh),
        (cw / 4).max(2),
        lh,
    ))
}

/// 选区在视口里占的每一行：`(相对行号, 起屏幕列, 止屏幕列)`。
///
/// 只返回**可见**的行，所以一条 5 万行的选区也只产出一屏矩形。
///
/// **1.1c** 起生产路径是 [`selection_rows_in`]；本函数保留为参照实现（同一条
/// 等价性测试）。
#[cfg_attr(not(test), allow(dead_code))]
pub fn selection_rows(
    src: &mut dyn TextSource,
    grid: &Grid,
    start: u64,
    end: u64,
) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    if start >= end {
        return out;
    }
    let (Some(first), Some(last)) = (src.line_of(start), src.line_of(end)) else {
        return out;
    };
    // 选区终点恰在某个行首时，那一行**不**高亮（语义是「选到上一行末尾」）。
    let last = match src.line_start(last) {
        Some(s) if s == end && last > first => last - 1,
        _ => last,
    };
    let lo = first.max(grid.top_line);
    let hi = last.min(grid.last_line());
    if lo > hi {
        return out;
    }
    for line in lo..=hi {
        let Some(rel_row) = grid.row_in_view(line) else {
            break;
        };
        let row = src.row_at(line);
        let Some(rs) = row.start else {
            continue;
        };
        let a = start.saturating_sub(rs) as u32;
        let b = end.min(row.end_after_eol()).saturating_sub(rs) as u32;
        let mut x0 = row.column_of_rel(a);
        let mut x1 = row.column_of_rel(b);
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
        }
        // 裁到视口宽度：超长行在被截断的地方也要有一个能看见的高亮段。
        out.push((
            rel_row as u32,
            x0.min(grid.columns),
            x1.min(grid.columns),
        ));
    }
    out
}

/// **阶段四 1.1c**：选区在视口里占的每一**视觉行**（软换行版）。
///
/// 一条被折成 N 段的缓冲行会产出至多 N 个矩形；每段只画与选区相交的那一截，
/// 且屏幕列按**段内**列算（Tab 从段首重算，与光标同一个口径）。
pub fn selection_rows_in(
    src: &mut dyn TextSource,
    rows: &[RenderedRow],
    start: u64,
    end: u64,
    page_rows: usize,
    columns: u32,
) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    if start >= end {
        return out;
    }
    let map = Map::new(rows);
    let (Some(first), Some(last)) = (src.line_of(start), src.line_of(end)) else {
        return out;
    };
    // 选区终点恰在某个行首时，那一行**不**高亮（语义是「选到上一行末尾」）。
    let last = match src.line_start(last) {
        Some(s) if s == end && last > first => last - 1,
        _ => last,
    };
    for line in first..=last {
        let Some((vf, vl)) = map.line_rows(line) else {
            continue;
        };
        let row = src.row_at(line);
        let Some(rs) = row.start else {
            continue;
        };
        let a = start.saturating_sub(rs) as u32;
        let b = end.min(row.end_after_eol()).saturating_sub(rs) as u32;
        for visual in vf..=vl {
            if visual >= page_rows.max(1) {
                break;
            }
            let Some(r) = map.at(visual) else {
                break;
            };
            let (seg_start, seg_end) = (r.seg.start, r.seg.end);
            let empty_row = seg_start == seg_end;
            if empty_row {
                // 空行：选区覆盖到它时画一条 1 px 的窄条（与旧路径一致）。
                if a > seg_start || b < seg_start {
                    continue;
                }
            } else if b <= seg_start || a >= seg_end {
                continue;
            }
            let lo = a.max(seg_start).min(seg_end);
            let hi = b.min(seg_end).max(seg_start);
            let mut x0 = row.column_in(seg_start, lo);
            let mut x1 = row.column_in(seg_start, hi);
            if x0 > x1 {
                std::mem::swap(&mut x0, &mut x1);
            }
            out.push((
                visual as u32,
                x0.min(columns.max(1)),
                x1.min(columns.max(1)),
            ));
        }
    }
    out
}

/// `PageUp/PageDown` 的展开：N 次「上/下一行」。
///
/// 这样「PageDown 保列」与「连按 N 次 ↓」是**同一段代码** —— 不可能一个对一个错。
/// `caret` 本身不保存「一屏几行」（那是窗口的事，由 `Grid.page_rows` 给）。
pub fn motion_sequence(motion: Motion, page_rows: usize) -> Vec<Motion> {
    let n = page_rows.max(1);
    match motion {
        Motion::PageUp => vec![Motion::LineUp; n],
        Motion::PageDown => vec![Motion::LineDown; n],
        other => vec![other],
    }
}

#[cfg(test)]
mod tests;











