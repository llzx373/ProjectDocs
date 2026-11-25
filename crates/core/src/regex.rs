//! **正则引擎**（FR-3.3 正则搜索 / FR-3.6 捕获组）—— 零第三方依赖的 RE2 子集。
//!
//! # 为什么自己写，而不是引 `regex`
//!
//! 与 `highlight` 不引 `regex` 是同一条理由（NFR-4.1「启动成本分级」的第一层）：
//! 搜索条每敲一个字符都要重新编译一次模式，而 `regex` crate 的编译期与二进制体积
//! 都远超「一个编辑器里的一条搜索框」应得的那一份。这里需要的是一个**可预测**的
//! 子集：线性时间（Pike VM，无回溯）、明确的语法错误位置、字节口径的偏移。
//!
//! # 支持什么（可执行的口径）
//!
//! | 构造 | 语义 |
//! |---|---|
//! | 字面量（含 UTF-8） | 按字节精确匹配；大小写不敏感时折叠 ASCII |
//! | `.` | 匹配**一个 UTF-8 字符**（换行除外）；非法字节各自算一个字节 |
//! | `[abc]` / `[a-z]` / `[^abc]` | 字符类只支持 **ASCII 成员与范围**；取反类匹配一个 UTF-8 字符 |
//! | `\d \w \s` / `\D \W \S` | ASCII 数字 / 字母数字 / 空白；大写形式匹配一个 UTF-8 字符 |
//! | `* + ? {n} {n,} {n,m}` | 贪婪；加 `?` 变懒惰（`*?` / `+?` / `??`） |
//! | `|` | 分支（左侧优先，与 RE2 的 leftmost-first 一致） |
//! | `(...)` / `(?:...)` | 捕获组 / 非捕获组 |
//! | `^` / `$` | 行首 / 行尾（LF、CRLF、CR 三种行尾都认） |
//! | `\b` / `\B` | ASCII 词边界（与 [`crate::search::is_word_byte`] 同一口径） |
//! | `\A` / `\z` | 文档开头 / 结尾 |
//! | `\n \r \t \f \v \0 \xHH` | 文本转义 / 十六进制字节 |
//! | `\\` `\.` `\[` … | 转义任意 ASCII 标点 |
//!
//! # 明确不支持（**报错并给位置**，不是静默当成字面量）
//!
//! - 反向引用 `\1`、环视 `(?=)` / `(?!)` / `(?<=)` / `(?<!)`、命名组 `(?P<>)`；
//! - Unicode 属性类 `\p{...}` / `\P{...}`；
//! - `[...]` 里的非 ASCII 成员（请用字面量或 `|`）；
//! - 可匹配**空串**的模式（`a*`、`^`、`a|`）—— 空命中会让「下一处」原地打转，
//!   也会让替换的从后往前循环无法收敛。要匹配零个或多个请用 `+` 或加一个必须字符。
//!
//! # 匹配长度上界（[`MAX_MATCH`]）
//!
//! 搜索是**分窗口**读的（[`crate::search::WINDOW`]），而正则的长度可变。本引擎约定
//! **单处匹配最长 [`MAX_MATCH`] 字节**：窗口向前多读 `MAX_MATCH - 1` 字节，于是
//! 起点在本窗负责区间的任何一处 ≤ 上界的匹配都能读完。超过上界的行会被切成多段，
//! 这是与「读量与文件大小无关」这条铁律的显式交换 —— 不用为了极少数超长行把一整份
//! 文档读进内存。
//!
//! # 大小写不敏感：**折叠的是字节**
//!
//! [`Regex::new`] 的 `case_sensitive = false` 会把模式里的 ASCII 字母与字符类折叠成
//! 小写，调用方（`search::Matcher`）同时把窗口字节折叠成小写。于是匹配器本身永远
//! 是大小写敏感的 —— 一条判据，不是两条。UTF-8 的多字节序列里不含 ASCII 字母
//! （续字节都 ≥ 0x80），所以折叠不会改变任何字符的字节长度，偏移也不会漂。
//!
//! # 为什么是 Pike VM
//!
//! 回溯式引擎在 `(a+)+$` 这类模式上会指数爆炸，而搜索是**每个窗口、每个起点**都可能
//! 跑的路径。Pike VM 用「每个字节位置一份线程表 + 按 pc 去重」把最坏情况压到
//! `O(字节数 × 指令数)`，且天然支持捕获组与贪婪/懒惰优先级。代价是每个线程带一份
//! 捕获槽；本模块把槽数限制在 `2 × (组数 + 1)`，并拒绝超过 [`MAX_GROUPS`] 个组。

use std::sync::Arc;

use memchr::memmem;

/// 单处匹配的字节上界。见模块文档「匹配长度上界」。
///
/// 取 1 MiB（与 [`crate::search::WINDOW`] 同一量级）：窗口向前多看这么多，于是
/// 起点在本窗负责区间的匹配都能读完；同时它也是 VM 的**单线程寿命上界** ——
/// 一个 `.*` 线程不会跨过 1 MiB，否则「读量与文件大小无关」就失守了。
pub const MAX_MATCH: u64 = 1024 * 1024;

/// 展开后的指令数上界（`{n,m}` 会复制子程序，必须有上限）。
pub const MAX_PROGRAM: usize = 20_000;

/// 单个量词的上界（`a{100000}` 不该把编译期拖进几百毫秒）。
pub const MAX_REPEAT: u32 = 500;

/// 捕获组数上界（替换串只支持 `$0`–`$99`）。
pub const MAX_GROUPS: usize = 99;

/// 嵌套深度上界（解析器的递归栈）。
const MAX_DEPTH: usize = 100;

const NONE: usize = usize::MAX;

/// 语法错误：`at` 是**模式字节**里的 0 基偏移，`message` 是给用户看的一句话。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegexError {
    /// 出错位置（模式字节下标，0 基）。
    pub at: usize,
    /// 原因（`&'static str`：不分配，状态栏每帧都要取）。
    pub message: &'static str,
}

/// 一处匹配。`caps` 与 `slots` 等长：`caps[0]`/`caps[1]` 是整处匹配，
/// 第 `i` 组占 `caps[2i]`/`caps[2i+1]`。未参与的组是 `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// 起点（haystack 内下标）。
    pub start: usize,
    /// 终点（不含）。
    pub end: usize,
    /// 捕获槽（绝对 haystack 下标）。
    pub caps: Vec<Option<usize>>,
}

impl Match {
    /// 匹配长度（字节）。
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// 长度为 0（本引擎在编译期拒绝空匹配，这里只为接口对称）。
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// 第 `i` 组的字节区间（相对 haystack）。
    pub fn group(&self, i: usize) -> Option<(usize, usize)> {
        let a = *self.caps.get(2 * i)?;
        let b = *self.caps.get(2 * i + 1)?;
        Some((a?, b?))
    }
}

/// 匹配上下文：窗口在文档里的位置，以及窗口两端各缺的那个字节。
///
/// # 为什么需要它（而不是「窗口里有什么就用什么」）
///
/// `^` / `$` / `\b` / `\A` / `\z` 的判据可能要**越过窗口边界**看一个字节。窗口是
/// 1 MiB 分片的，若在边界上直接回答「前面没有字节 ⇒ 是行首」，那么每一扇窗口的
/// 第一行都会变成「行首」—— 症状是 `^foo` 在 1 MiB 边界处多出命中。
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// 窗口字节。
    pub hay: &'a [u8],
    /// 窗口起点在文档里的字节偏移。
    pub base: u64,
    /// 文档总字节数。
    pub total: u64,
    /// 窗口前一个字节（`base == 0` 时为 `None`）。
    pub before: Option<u8>,
    /// 窗口后第一个字节（窗口到文档末尾时为 `None`）。
    pub after: Option<u8>,
    /// 窗口后第二个字节（判 CRLF 的 `$` 用）。
    pub after2: Option<u8>,
}

impl<'a> Context<'a> {
    /// 建一个上下文。
    pub fn new(
        hay: &'a [u8],
        base: u64,
        total: u64,
        before: Option<u8>,
        after: Option<u8>,
        after2: Option<u8>,
    ) -> Self {
        Self {
            hay,
            base,
            total,
            before,
            after,
            after2,
        }
    }

    /// 窗口内第 `i` 个位置**之前**的那个字节。
    fn prev(&self, i: usize) -> Option<u8> {
        if i > 0 {
            self.hay.get(i - 1).copied()
        } else {
            self.before
        }
    }

    /// 窗口内第 `i` 个位置**之后**的那个字节。
    fn next(&self, i: usize) -> Option<u8> {
        self.hay.get(i).copied().or(self.after)
    }

    /// 第 `i` 个位置之后的第二个字节（判 CRLF）。
    fn next2(&self, i: usize) -> Option<u8> {
        if i + 1 < self.hay.len() {
            self.hay.get(i + 1).copied()
        } else if i + 1 == self.hay.len() {
            self.after
        } else {
            self.after2
        }
    }

    /// 第 `i` 个位置是不是 UTF-8 字符边界。
    ///
    /// 判据只看**后一个字节**：位置 `i` 落在字符中间 ⇔ `hay[i]` 是续字节
    /// （`10xxxxxx`）。末尾位置是边界。窗口边界处用 `after`。
    pub fn is_boundary(&self, i: usize) -> bool {
        if i == 0 || i >= self.hay.len() {
            return true;
        }
        (self.hay[i] & 0xC0) != 0x80
    }

    /// 断言是否成立。
    fn holds(&self, a: Assert, i: usize) -> bool {
        match a {
            Assert::LineStart => {
                if self.base + i as u64 == 0 {
                    return true;
                }
                let prev = self.prev(i);
                if prev == Some(b'\n') {
                    return true;
                }
                // CR 单独成行；CRLF 的 `\r` 后面紧跟 `\n`，那个位置不是行首。
                prev == Some(b'\r') && self.next(i) != Some(b'\n')
            }
            Assert::LineEnd => {
                if self.base + i as u64 >= self.total {
                    return true;
                }
                let next = self.next(i);
                if next == Some(b'\n') {
                    return true;
                }
                next == Some(b'\r') && self.next2(i) != Some(b'\n')
            }
            Assert::DocStart => self.base + i as u64 == 0,
            Assert::DocEnd => self.base + i as u64 >= self.total,
            Assert::WordBoundary => self.word_boundary(i),
            Assert::NotWordBoundary => !self.word_boundary(i),
        }
    }

    fn word_boundary(&self, i: usize) -> bool {
        let left = self.prev(i).map(is_word).unwrap_or(false);
        let right = self.next(i).map(is_word).unwrap_or(false);
        left != right
    }
}

/// ASCII 词字符（与 `search::is_word_byte` 同一口径：`_` 不算）。
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

// ── 指令与程序 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Assert {
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    WordBoundary,
    NotWordBoundary,
}

/// 一条指令。非分支指令的「下一条」恒为 `pc + 1`（编译时保证连续布局）。
#[derive(Debug, Clone, Copy)]
enum Inst {
    /// 匹配一个字面字节。
    Byte(u8),
    /// 匹配一个在集合里的字节。
    Class([u64; 4]),
    /// 先试 `a`，再试 `b`（`a` 优先）。
    Split(usize, usize),
    /// 无条件跳到 `a`。
    Jmp(usize),
    /// 把当前位置写进捕获槽。
    Save(usize),
    /// 零宽断言。
    Assert(Assert),
    /// 整处匹配成功。
    Match,
}

#[derive(Debug)]
struct Program {
    insts: Vec<Inst>,
    slots: usize,
    /// 可能的首字节集合（用来跳过不可能的起点）。
    first: [u64; 4],
    /// 必须出现在匹配开头的字面量前缀（空 = 没有）。
    prefix: Vec<u8>,
    /// 每处匹配都**必须包含**的字节（去重；用来在整窗预筛里直接判死）。
    ///
    /// 例：`a.*@` 的必需字节是 `a` 与 `@`。窗口里没有 `@` 时，一个 VM 步骤都
    /// 不用跑 —— 这正是 `a.*@` 在 1 GiB 上不会退化成长时间扫描的原因。
    required: Vec<u8>,
}

/// 一个已编译的正则。`Clone` 是廉价的（`Arc`）。
#[derive(Clone)]
pub struct Regex {
    prog: Arc<Program>,
}

impl std::fmt::Debug for Regex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Regex")
            .field("insts", &self.prog.insts.len())
            .field("slots", &self.prog.slots)
            .field("prefix", &String::from_utf8_lossy(&self.prog.prefix))
            .finish()
    }
}

impl PartialEq for Regex {
    fn eq(&self, other: &Self) -> bool {
        // 同一个 `Regex` 的克隆共享程序；两个独立编译的同一模式不必逐指令比较
        // （`Pattern` 的相等只用于测试，见它自己的 `PartialEq`）。
        Arc::ptr_eq(&self.prog, &other.prog)
    }
}

impl Eq for Regex {}

impl Regex {
    /// 编译一个模式。`case_sensitive = false` 时折叠模式里的 ASCII 大小写；
    /// 调用方必须同时折叠待匹配的字节（见模块文档）。
    pub fn new(raw: &[u8], case_sensitive: bool) -> Result<Self, RegexError> {
        if raw.is_empty() {
            return Err(RegexError {
                at: 0,
                message: "正则不能为空",
            });
        }
        let parser = Parser::new(raw, !case_sensitive);
        let (root, groups) = parser.parse()?;
        if nullable(&root) {
            return Err(RegexError {
                at: 0,
                message: "这个正则能匹配空串（如 a* / ^）；请至少匹配一个字符（如用 +）",
            });
        }
        let mut compiler = Compiler::new();
        compiler.emit(Inst::Save(0))?;
        compiler.compile(&root)?;
        compiler.emit(Inst::Save(1))?;
        compiler.emit(Inst::Match)?;
        if compiler.insts.len() > MAX_PROGRAM {
            return Err(RegexError {
                at: 0,
                message: "正则展开后太大（超过指令上界）；请减少量词或分组",
            });
        }
        let first = first_set(&compiler.insts);
        let mut prefix = Vec::new();
        required_prefix(&root, &mut prefix);
        let mut required = Vec::new();
        collect_required(&root, &mut required);
        Ok(Self {
            prog: Arc::new(Program {
                insts: compiler.insts,
                slots: 2 * (groups + 1),
                first,
                prefix,
                required,
            }),
        })
    }

    /// 捕获槽数（`2 × (组数 + 1)`）。
    pub fn slots(&self) -> usize {
        self.prog.slots
    }

    /// 指令数（诊断用）。
    pub fn program_len(&self) -> usize {
        self.prog.insts.len()
    }

    /// 必须是匹配开头的字面量前缀（可能为空；用于 `memmem` 加速）。
    pub fn prefix(&self) -> &[u8] {
        &self.prog.prefix
    }

    /// 在 haystack 的 `start` 位置**锚定**匹配一次。
    pub fn match_at(&self, hay: &[u8], start: usize, ctx: &Context<'_>) -> Option<Match> {
        if start > hay.len() {
            return None;
        }
        if self.prog.slots == 2 {
            return self.match_simple_at(hay, start, ctx);
        }
        let prog = &self.prog;
        let mut clist = ThreadList::new(prog.insts.len());
        let mut nlist = ThreadList::new(prog.insts.len());
        let mut best: Option<Match> = None;
        let mut caps = vec![NONE; prog.slots];
        caps[0] = start;
        clist.clear();
        add_thread(&mut clist, prog, 0, caps, start, ctx, &mut best);

        for pos in start..hay.len() {
            if clist.threads.is_empty() {
                break;
            }
            nlist.clear();
            let b = hay[pos];
            for i in 0..clist.threads.len() {
                let t = clist.threads[i].clone();
                if pos.saturating_sub(t.caps[0]) >= MAX_MATCH as usize {
                    continue;
                }
                let matched = match prog.insts[t.pc] {
                    Inst::Byte(lit) => b == lit,
                    Inst::Class(set) => set_has(&set, b),
                    _ => false,
                };
                if matched {
                    let keep_going =
                        add_thread(&mut nlist, prog, t.pc + 1, t.caps, pos + 1, ctx, &mut best);
                    if !keep_going {
                        break;
                    }
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
        }
        best
    }

    /// 从 `from` 起找**最靠左**的一处匹配（起点 ≥ `from`）。
    ///
    /// # 为什么是**单遍无锚** VM，而不是「每个候选起点跑一次 `match_at`」
    ///
    /// 后者对 `a.*z` 这类模式会退化成平方级：前缀 `a` 在每个字节都命中，而每次
    /// `match_at` 都要扫到 1 MiB 上界才失败。单遍 VM 在每个位置只把「起始线程」
    /// 加进同一张表，按 `pc` 去重（先到的线程优先级更高），于是整个窗口是
    /// `O(字节数 × 指令数)`，与模式在文件里出现多少次无关。
    ///
    /// 两条加速：
    /// 1. 有字面量前缀时，只在**前缀真正出现**的位置加起始线程；线程表空了就直接
    ///    用 `memmem` 跳到下一个候选，跳过中间的字节。
    /// 2. 没有前缀时用首字节集合做同样的跳转。
    pub fn find_from(&self, hay: &[u8], from: usize, ctx: &Context<'_>) -> Option<Match> {
        if from > hay.len() {
            return None;
        }
        let prog = &self.prog;
        // 整窗预筛：任何一处匹配都必须包含这些字节。缺一个就一个 VM 步骤都不跑。
        for &b in &prog.required {
            if memchr::memchr(b, hay).is_none() {
                return None;
            }
        }
        if prog.slots == 2 {
            return self.find_simple(hay, from, ctx);
        }
        let mut clist = ThreadList::new(prog.insts.len());
        let mut nlist = ThreadList::new(prog.insts.len());
        let mut best: Option<Match> = None;
        // 代数戳从 0 开始；不清一次的话「所有 pc 都等于当前代数」，第一个起始
        // 线程的每个指令都会被当成已访问而直接丢掉（整条搜索返回 None）。
        clist.clear();
        let mut pos = from;
        loop {
            // ① 在线程表为空（或还没找到匹配）时跳到下一个可能的起点。
            if clist.threads.is_empty() {
                if best.is_some() {
                    return best;
                }
                pos = next_start(hay, pos, prog)?;
            }
            // ② 在 `pos` 加一个新的起始线程（一旦有 best，更晚的起点只会更差）。
            //    有字面量前缀时只在**前缀真正出现**的位置加：否则线程会立刻死，
            //    白白让每个字节都走一遍 `add_thread`。
            if best.is_none()
                && (prog.prefix.is_empty() || hay[pos..].starts_with(&prog.prefix))
            {
                let mut caps = vec![NONE; prog.slots];
                caps[0] = pos;
                add_thread(&mut clist, prog, 0, caps, pos, ctx, &mut best);
            }
            if pos >= hay.len() {
                return best;
            }
            // ③ 用 `hay[pos]` 推进一步。
            nlist.clear();
            let b = hay[pos];
            for i in 0..clist.threads.len() {
                let t = clist.threads[i].clone();
                if pos.saturating_sub(t.caps[0]) >= MAX_MATCH as usize {
                    continue;
                }
                let matched = match prog.insts[t.pc] {
                    Inst::Byte(lit) => b == lit,
                    Inst::Class(set) => set_has(&set, b),
                    _ => false,
                };
                if matched {
                    let keep_going =
                        add_thread(&mut nlist, prog, t.pc + 1, t.caps, pos + 1, ctx, &mut best);
                    if !keep_going {
                        break;
                    }
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
            pos += 1;
        }
    }

    /// **无捕获组快路径**：线程只带 `(pc, start)`，没有每个线程一份的捕获数组。
    ///
    /// # 为什么它值得单独写一份
    ///
    /// 搜索/替换里绝大多数模式没有捕获组（`fn\s+\w+`、`a.*@`、`^TODO`）。通用
    /// VM 的每个线程要克隆一个 `Vec<usize>`，在 `.*` 这种长匹配上会退化成
    /// 2.5 MB/s 量级 —— 1 GiB 要几分钟。快路径把线程缩成两个 `usize`，
    /// 1 GiB 的全窗扫描回到可用范围（实测见 `research/phase-5`）。
    fn match_simple_at(&self, hay: &[u8], start: usize, ctx: &Context<'_>) -> Option<Match> {
        let prog = &self.prog;
        let mut clist = SimpleList::new(prog.insts.len());
        let mut nlist = SimpleList::new(prog.insts.len());
        let mut best: Option<Match> = None;
        clist.clear();
        add_thread_simple(&mut clist, prog, 0, start, start, ctx, &mut best);
        for pos in start..hay.len() {
            if clist.threads.is_empty() {
                break;
            }
            nlist.clear();
            let b = hay[pos];
            for i in 0..clist.threads.len() {
                let t = clist.threads[i];
                if pos.saturating_sub(t.start) >= MAX_MATCH as usize {
                    continue;
                }
                let matched = match prog.insts[t.pc] {
                    Inst::Byte(lit) => b == lit,
                    Inst::Class(set) => set_has(&set, b),
                    _ => false,
                };
                if matched {
                    let keep_going =
                        add_thread_simple(&mut nlist, prog, t.pc + 1, t.start, pos + 1, ctx, &mut best);
                    if !keep_going {
                        break;
                    }
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
        }
        best
    }

    fn find_simple(&self, hay: &[u8], from: usize, ctx: &Context<'_>) -> Option<Match> {
        let prog = &self.prog;
        let mut clist = SimpleList::new(prog.insts.len());
        let mut nlist = SimpleList::new(prog.insts.len());
        let mut best: Option<Match> = None;
        clist.clear();
        let mut pos = from;
        loop {
            if clist.threads.is_empty() {
                if best.is_some() {
                    return best;
                }
                pos = next_start(hay, pos, prog)?;
            }
            if best.is_none()
                && (prog.prefix.is_empty() || hay[pos..].starts_with(&prog.prefix))
            {
                add_thread_simple(&mut clist, prog, 0, pos, pos, ctx, &mut best);
            }
            if pos >= hay.len() {
                return best;
            }
            nlist.clear();
            let b = hay[pos];
            for i in 0..clist.threads.len() {
                let t = clist.threads[i];
                if pos.saturating_sub(t.start) >= MAX_MATCH as usize {
                    continue;
                }
                let matched = match prog.insts[t.pc] {
                    Inst::Byte(lit) => b == lit,
                    Inst::Class(set) => set_has(&set, b),
                    _ => false,
                };
                if matched {
                    let keep_going =
                        add_thread_simple(&mut nlist, prog, t.pc + 1, t.start, pos + 1, ctx, &mut best);
                    if !keep_going {
                        break;
                    }
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
            pos += 1;
        }
    }
}

/// 从 `from` 起找下一个**可能的起始位置**（前缀出现处 / 首字节集合命中处）。
///
/// 线程表为空时用它直接跳过中间的字节：一个 1 MiB 窗口里若前缀只出现两次，
/// 中间的 999,998 个字节一个 VM 步骤都不用跑。
fn next_start(hay: &[u8], from: usize, prog: &Program) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    if !prog.prefix.is_empty() {
        memmem::find(&hay[from..], &prog.prefix).map(|rel| from + rel)
    } else {
        hay[from..]
            .iter()
            .position(|&b| set_has(&prog.first, b))
            .map(|rel| from + rel)
    }
}

// ── Pike VM 的线程表 ──────────────────────────────────────────────────────

#[derive(Clone)]
struct Thread {
    pc: usize,
    caps: Vec<usize>,
}

/// 每个位置一份的线程表。`seen` 用「代数戳」而不是每次清零：
/// 1 MiB 窗口 × 每个字节位置都要换一份表，清零 2 万项会变成热路径成本。
struct ThreadList {
    threads: Vec<Thread>,
    seen: Vec<u32>,
    generation: u32,
}

impl ThreadList {
    fn new(n: usize) -> Self {
        Self {
            threads: Vec::new(),
            seen: vec![0; n],
            generation: 0,
        }
    }

    fn clear(&mut self) {
        self.threads.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen.fill(0);
            self.generation = 1;
        }
    }

    fn seen(&self, pc: usize) -> bool {
        self.seen[pc] == self.generation
    }

    fn mark(&mut self, pc: usize) {
        self.seen[pc] = self.generation;
    }
}

/// 按优先级把 `pc` 以及它后面的零宽指令展开，直到遇到消费字节的指令。
///
/// 返回 `false` 表示「这条路径命中了 Match，后面的低优先级路径全部作废」。
fn add_thread(
    list: &mut ThreadList,
    prog: &Program,
    pc: usize,
    caps: Vec<usize>,
    pos: usize,
    ctx: &Context<'_>,
    best: &mut Option<Match>,
) -> bool {
    // 显式栈而不是递归：`Save`/`Assert`/`Jmp` 可以形成很长的链，递归会爆栈。
    // LIFO 的顺序要保证「first target 先出栈」：压 b 再压 a。
    let mut stack = vec![(pc, caps)];
    while let Some((pc, mut caps)) = stack.pop() {
        if list.seen(pc) {
            continue;
        }
        list.mark(pc);
        match prog.insts[pc] {
            Inst::Byte(_) | Inst::Class(_) => list.threads.push(Thread { pc, caps }),
            Inst::Split(a, b) => {
                stack.push((b, caps.clone()));
                stack.push((a, caps));
            }
            Inst::Jmp(a) => stack.push((a, caps)),
            Inst::Save(slot) => {
                if slot < caps.len() {
                    caps[slot] = pos;
                }
                stack.push((pc + 1, caps));
            }
            Inst::Assert(a) => {
                if ctx.holds(a, pos) {
                    stack.push((pc + 1, caps));
                }
            }
            Inst::Match => {
                caps[1] = pos;
                *best = Some(match_from_slots(&caps));
                return false;
            }
        }
    }
    true
}

/// 无捕获组快路径的线程：只有 pc 与起点。
#[derive(Clone, Copy)]
struct SimpleThread {
    pc: usize,
    start: usize,
}

struct SimpleList {
    threads: Vec<SimpleThread>,
    seen: Vec<u32>,
    generation: u32,
}

impl SimpleList {
    fn new(n: usize) -> Self {
        Self {
            threads: Vec::new(),
            seen: vec![0; n],
            generation: 0,
        }
    }

    fn clear(&mut self) {
        self.threads.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen.fill(0);
            self.generation = 1;
        }
    }

    fn seen(&self, pc: usize) -> bool {
        self.seen[pc] == self.generation
    }

    fn mark(&mut self, pc: usize) {
        self.seen[pc] = self.generation;
    }
}

/// `add_thread` 的无捕获组版本：不克隆捕获数组，命中时用 `start` + `pos` 组成整处。
fn add_thread_simple(
    list: &mut SimpleList,
    prog: &Program,
    pc: usize,
    start: usize,
    pos: usize,
    ctx: &Context<'_>,
    best: &mut Option<Match>,
) -> bool {
    let mut stack = vec![(pc, start)];
    while let Some((pc, start)) = stack.pop() {
        if list.seen(pc) {
            continue;
        }
        list.mark(pc);
        match prog.insts[pc] {
            Inst::Byte(_) | Inst::Class(_) => list.threads.push(SimpleThread { pc, start }),
            Inst::Split(a, b) => {
                stack.push((b, start));
                stack.push((a, start));
            }
            Inst::Jmp(a) => stack.push((a, start)),
            // slots == 2 时 Save(0)/Save(1) 的位置已经由 `start` 与 `pos` 表达。
            Inst::Save(_) => stack.push((pc + 1, start)),
            Inst::Assert(a) => {
                if ctx.holds(a, pos) {
                    stack.push((pc + 1, start));
                }
            }
            Inst::Match => {
                *best = Some(Match {
                    start,
                    end: pos,
                    caps: vec![Some(start), Some(pos)],
                });
                return false;
            }
        }
    }
    true
}

fn match_from_slots(slots: &[usize]) -> Match {
    let start = slots.first().copied().unwrap_or(NONE);
    let end = slots.get(1).copied().unwrap_or(NONE);
    let caps = slots
        .iter()
        .map(|&v| if v == NONE { None } else { Some(v) })
        .collect();
    Match {
        start: if start == NONE { 0 } else { start },
        end: if end == NONE { 0 } else { end },
        caps,
    }
}

// ── 字节集合 ──────────────────────────────────────────────────────────────

#[inline]
fn set_has(set: &[u64; 4], b: u8) -> bool {
    set[(b >> 6) as usize] & (1u64 << (b & 63)) != 0
}

fn set_add(set: &mut [u64; 4], b: u8) {
    set[(b >> 6) as usize] |= 1u64 << (b & 63);
}

fn set_or(dst: &mut [u64; 4], src: &[u64; 4]) {
    for i in 0..4 {
        dst[i] |= src[i];
    }
}

fn set_range(set: &mut [u64; 4], from: u8, to: u8) {
    for b in from..=to {
        set_add(set, b);
    }
}

fn set_complement_ascii(set: &[u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    for b in 0..=127u8 {
        if !set_has(set, b) {
            set_add(&mut out, b);
        }
    }
    out
}

fn ascii_alnum() -> [u64; 4] {
    let mut s = [0u64; 4];
    set_range(&mut s, b'0', b'9');
    set_range(&mut s, b'A', b'Z');
    set_range(&mut s, b'a', b'z');
    s
}

fn ascii_digits() -> [u64; 4] {
    let mut s = [0u64; 4];
    set_range(&mut s, b'0', b'9');
    s
}

fn ascii_space() -> [u64; 4] {
    let mut s = [0u64; 4];
    for b in [0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x20] {
        set_add(&mut s, b);
    }
    s
}

fn dot_set() -> [u64; 4] {
    let mut s = [0u64; 4];
    for b in 0..=127u8 {
        if b != b'\n' {
            set_add(&mut s, b);
        }
    }
    s
}

fn non_ascii_set() -> [u64; 4] {
    let mut s = [0u64; 4];
    set_range(&mut s, 0x80, 0xFF);
    s
}

/// 把集合里 ASCII 字母的大小写两半都补上（大小写不敏感）。
fn case_close(set: &mut [u64; 4]) {
    for b in b'a'..=b'z' {
        if set_has(set, b) {
            set_add(set, b.to_ascii_uppercase());
        }
    }
    for b in b'A'..=b'Z' {
        if set_has(set, b) {
            set_add(set, b.to_ascii_lowercase());
        }
    }
}

// ── AST 与解析器 ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Node {
    /// 什么都不匹配。
    Empty,
    /// 一个字面字节。
    Byte(u8),
    /// 一个字节在集合里（正向字符类）。
    Class([u64; 4]),
    /// 一个 **UTF-8 字符**：ASCII 部分由集合给出；非 ASCII 全允许。
    /// 只用于 `.`、取反类与 `\D \W \S`。
    CodePointClass([u64; 4]),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        lazy: bool,
    },
    Group {
        index: usize,
        node: Box<Node>,
    },
    Assert(Assert),
}

struct Parser<'a> {
    raw: &'a [u8],
    pos: usize,
    groups: usize,
    fold: bool,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(raw: &'a [u8], fold: bool) -> Self {
        Self {
            raw,
            pos: 0,
            groups: 0,
            fold,
            depth: 0,
        }
    }

    fn parse(mut self) -> Result<(Node, usize), RegexError> {
        let node = self.parse_alt()?;
        if self.pos < self.raw.len() {
            // 只有 `)` 能在这里停下：它没有对应的 `(`。
            return Err(self.err(self.pos, "多余的右括号"));
        }
        Ok((node, self.groups))
    }

    fn err(&self, at: usize, message: &'static str) -> RegexError {
        RegexError { at, message }
    }

    fn peek(&self) -> Option<u8> {
        self.raw.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn parse_alt(&mut self) -> Result<Node, RegexError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err(self.pos, "正则嵌套太深（超过 100 层）"));
        }
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some(b'|') {
            self.pos += 1;
            branches.push(self.parse_concat()?);
        }
        self.depth -= 1;
        if branches.len() == 1 {
            Ok(branches.pop().unwrap_or(Node::Empty))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<Node, RegexError> {
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            items.push(self.parse_repeat()?);
        }
        match items.len() {
            0 => Ok(Node::Empty),
            1 => Ok(items.pop().unwrap_or(Node::Empty)),
            _ => Ok(Node::Concat(items)),
        }
    }

    fn parse_repeat(&mut self) -> Result<Node, RegexError> {
        let mut node = self.parse_atom()?;
        let (min, max, lazy) = match self.peek() {
            Some(b'*') => {
                self.pos += 1;
                (0, None, false)
            }
            Some(b'+') => {
                self.pos += 1;
                (1, None, false)
            }
            Some(b'?') => {
                self.pos += 1;
                (0, Some(1), false)
            }
            Some(b'{') => {
                let at = self.pos;
                let (min, max) = self.parse_braces(at)?;
                (min, max, false)
            }
            _ => return Ok(node),
        };
        let lazy = if self.peek() == Some(b'?') {
            self.pos += 1;
            true
        } else {
            lazy
        };
        // 量词连用（`a**` / `a{2}+`）几乎总是笔误，明确拒绝而不是猜。
        if matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) {
            return Err(self.err(self.pos, "量词不能连用（请用分组）"));
        }
        if min > MAX_REPEAT || max.unwrap_or(min) > MAX_REPEAT {
            return Err(self.err(self.pos, "量词超出上界 500"));
        }
        node = Node::Repeat {
            node: Box::new(node),
            min,
            max,
            lazy,
        };
        Ok(node)
    }

    /// 解析 `{n}` / `{n,}` / `{n,m}`（`self.pos` 指向 `{`）。
    fn parse_braces(&mut self, at: usize) -> Result<(u32, Option<u32>), RegexError> {
        self.pos += 1; // '{'
        let min = self.parse_u32(at)?;
        let max = if self.peek() == Some(b',') {
            self.pos += 1;
            if self.peek() == Some(b'}') {
                None
            } else {
                Some(self.parse_u32(at)?)
            }
        } else {
            Some(min)
        };
        if self.peek() != Some(b'}') {
            return Err(self.err(at, "量词 `{...}` 没有闭合"));
        }
        self.pos += 1;
        if let Some(m) = max {
            if m < min {
                return Err(self.err(at, "量词的右界小于左界"));
            }
        }
        Ok((min, max))
    }

    fn parse_u32(&mut self, at: usize) -> Result<u32, RegexError> {
        let start = self.pos;
        let mut v: u32 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            self.pos += 1;
            v = v
                .saturating_mul(10)
                .saturating_add(u32::from(b - b'0'));
        }
        if self.pos == start {
            return Err(self.err(at, "量词缺少数值"));
        }
        Ok(v)
    }

    fn parse_atom(&mut self) -> Result<Node, RegexError> {
        let at = self.pos;
        let Some(b) = self.bump() else {
            return Err(self.err(at, "模式意外结束"));
        };
        match b {
            b'(' => {
                if self.peek() == Some(b'?') {
                    self.pos += 1;
                    if self.peek() == Some(b':') {
                        self.pos += 1;
                        let node = self.parse_alt()?;
                        if self.bump() != Some(b')') {
                            return Err(self.err(at, "分组没有闭合"));
                        }
                        return Ok(node);
                    }
                    return Err(self.err(
                        at,
                        "不支持的组语法（只支持 (...) 与 (?:...)；不支持环视 / 命名组 / 内联标志）",
                    ));
                }
                self.groups += 1;
                if self.groups > MAX_GROUPS {
                    return Err(self.err(at, "捕获组超过 99 个"));
                }
                let index = self.groups;
                let node = self.parse_alt()?;
                if self.bump() != Some(b')') {
                    return Err(self.err(at, "分组没有闭合"));
                }
                Ok(Node::Group {
                    index,
                    node: Box::new(node),
                })
            }
            b'[' => self.parse_class(at),
            b'.' => Ok(Node::CodePointClass(dot_set())),
            b'^' => Ok(Node::Assert(Assert::LineStart)),
            b'$' => Ok(Node::Assert(Assert::LineEnd)),
            b'\\' => self.parse_escape(at),
            b'*' | b'+' | b'?' | b'{' => Err(self.err(at, "量词前面没有可重复的内容")),
            b')' => Err(self.err(at, "多余的右括号")),
            b'|' => Err(self.err(at, "分支前面没有内容")),
            _ => {
                let lit = if self.fold {
                    b.to_ascii_lowercase()
                } else {
                    b
                };
                Ok(Node::Byte(lit))
            }
        }
    }

    fn parse_escape(&mut self, at: usize) -> Result<Node, RegexError> {
        let Some(b) = self.bump() else {
            return Err(self.err(at, "模式以反斜杠结尾"));
        };
        match b {
            b'd' => Ok(Node::Class(ascii_digits())),
            b'D' => Ok(Node::CodePointClass(set_complement_ascii(&ascii_digits()))),
            b'w' => Ok(Node::Class(ascii_alnum())),
            b'W' => Ok(Node::CodePointClass(set_complement_ascii(&ascii_alnum()))),
            b's' => Ok(Node::Class(ascii_space())),
            b'S' => Ok(Node::CodePointClass(set_complement_ascii(&ascii_space()))),
            b'b' => Ok(Node::Assert(Assert::WordBoundary)),
            b'B' => Ok(Node::Assert(Assert::NotWordBoundary)),
            b'A' => Ok(Node::Assert(Assert::DocStart)),
            b'z' => Ok(Node::Assert(Assert::DocEnd)),
            b'n' => Ok(Node::Byte(b'\n')),
            b'r' => Ok(Node::Byte(b'\r')),
            b't' => Ok(Node::Byte(b'\t')),
            b'f' => Ok(Node::Byte(0x0C)),
            b'v' => Ok(Node::Byte(0x0B)),
            b'0' => Ok(Node::Byte(0)),
            b'x' => Ok(Node::Byte(self.parse_hex(at)?)),
            b'1'..=b'9' => Err(self.err(at, "不支持反向引用 \\1–\\9")),
            b'p' | b'P' => Err(self.err(at, "不支持 Unicode 属性类 \\p{...} / \\P{...}")),
            _ => {
                let lit = if self.fold {
                    b.to_ascii_lowercase()
                } else {
                    b
                };
                Ok(Node::Byte(lit))
            }
        }
    }

    fn parse_hex(&mut self, at: usize) -> Result<u8, RegexError> {
        let hi = self.bump().and_then(hex_val);
        let lo = self.bump().and_then(hex_val);
        match (hi, lo) {
            (Some(h), Some(l)) => Ok(h * 16 + l),
            _ => Err(self.err(at, "\\x 后面要跟两个十六进制数字")),
        }
    }

    /// 解析 `[...]`（`[` 已消费，`at` 指向 `[`）。
    fn parse_class(&mut self, at: usize) -> Result<Node, RegexError> {
        let negated = self.peek() == Some(b'^');
        if negated {
            self.pos += 1;
        }
        let mut set = [0u64; 4];
        let mut first = true;
        loop {
            let Some(b) = self.peek() else {
                return Err(self.err(at, "字符类没有闭合的 `]`"));
            };
            if b == b']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            let item = self.parse_class_item(at)?;
            match item {
                ClassItem::Set(s) => set_or(&mut set, &s),
                ClassItem::Byte(start) => {
                    // 范围：`a-z`（只支持 ASCII 单字节）。
                    if self.peek() == Some(b'-')
                        && self.raw.get(self.pos + 1).copied() != Some(b']')
                    {
                        self.pos += 1;
                        let end = self.parse_class_item(at)?;
                        match end {
                            ClassItem::Byte(z) => {
                                if start > z {
                                    return Err(self.err(at, "字符类的范围右端小于左端"));
                                }
                                set_range(&mut set, start, z);
                            }
                            ClassItem::Set(s) => {
                                // `[a-\d]` 不是范围：按 `a`、`-`、`\d` 三个成员处理。
                                set_add(&mut set, start);
                                set_add(&mut set, b'-');
                                set_or(&mut set, &s);
                            }
                        }
                    } else {
                        set_add(&mut set, start);
                    }
                }
            }
        }
        if self.fold {
            case_close(&mut set);
        }
        if negated {
            Ok(Node::CodePointClass(set_complement_ascii(&set)))
        } else {
            Ok(Node::Class(set))
        }
    }

    /// 解析一个字符类成员。
    fn parse_class_item(&mut self, class_at: usize) -> Result<ClassItem, RegexError> {
        let Some(b) = self.bump() else {
            return Err(self.err(class_at, "字符类没有闭合的 `]`"));
        };
        if b == b']' {
            // 只有「第一个成员」时走到这里（`[]a]` 的 `]` 是字面量）。
            return Ok(ClassItem::Byte(b']'));
        }
        if b != b'\\' {
            if b >= 0x80 {
                return Err(self.err(
                    self.pos - 1,
                    "字符类只支持 ASCII 成员（非 ASCII 请用字面量或 |）",
                ));
            }
            return Ok(ClassItem::Byte(self.fold_byte(b)));
        }
        let at = self.pos - 1;
        let Some(e) = self.bump() else {
            return Err(self.err(at, "模式以反斜杠结尾"));
        };
        if let Some(s) = class_escape_set(e) {
            return Ok(ClassItem::Set(s));
        }
        let byte = match e {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'f' => 0x0C,
            b'v' => 0x0B,
            b'0' => 0,
            b'x' => self.parse_hex(at)?,
            b'D' | b'W' | b'S' => {
                return Err(self.err(at, "字符类里的 \\D/\\W/\\S 暂不支持（请用取反类）"));
            }
            _ => {
                if e >= 0x80 {
                    return Err(self.err(
                        at,
                        "字符类只支持 ASCII 成员（非 ASCII 请用字面量或 |）",
                    ));
                }
                e
            }
        };
        Ok(ClassItem::Byte(self.fold_byte(byte)))
    }

    fn fold_byte(&self, b: u8) -> u8 {
        if self.fold {
            b.to_ascii_lowercase()
        } else {
            b
        }
    }
}

/// 字符类成员：一个单字节，或一个类转义（`\d` / `\w` / `\s`）带来的集合。
enum ClassItem {
    Byte(u8),
    Set([u64; 4]),
}

fn class_escape_set(e: u8) -> Option<[u64; 4]> {
    match e {
        b'd' => Some(ascii_digits()),
        b'w' => Some(ascii_alnum()),
        b's' => Some(ascii_space()),
        _ => None,
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 一个节点是否能匹配空串（本引擎拒绝这类模式）。
fn nullable(node: &Node) -> bool {
    match node {
        Node::Empty | Node::Assert(_) => true,
        Node::Byte(_) | Node::Class(_) | Node::CodePointClass(_) => false,
        Node::Concat(items) => items.iter().all(nullable),
        Node::Alt(items) => items.iter().any(nullable),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
        Node::Group { node, .. } => nullable(node),
    }
}

/// 取「必须出现在匹配开头」的字面量前缀。
///
/// 返回 `false` 表示「后面的节点不再能贡献前缀」；已经压进 `out` 的字节仍然成立。
/// 分支、可选重复、字符类都会让前缀在这里截止 —— 宁可少用一次 `memmem`，
/// 也不能把「必须在开头」错当成「可能在中间」（`a{2}foo` 的 `afoo` 就是一例）。
fn required_prefix(node: &Node, out: &mut Vec<u8>) -> bool {
    match node {
        Node::Byte(b) => {
            out.push(*b);
            true
        }
        Node::Concat(items) => {
            for item in items {
                if !required_prefix(item, out) {
                    return false;
                }
            }
            true
        }
        Node::Group { node, .. } => required_prefix(node, out),
        Node::Assert(_) => true,
        Node::Repeat { node, min, .. } if *min >= 1 => {
            required_prefix(node, out);
            // 重复至少一次之后，下一段未必紧跟在第一份后面（`a{2}foo`）。
            false
        }
        _ => false,
    }
}

/// 收集「每处匹配都必须包含」的字面字节。
///
/// - `Concat`：任一子节点的必需字节仍然必需；
/// - `Group` / 至少重复一次的 `Repeat`：子节点的必需字节；
/// - `Alt`：只保留**所有分支都有**的字节（交集）；
/// - 字符类 / `.` / 断言：没有单一必需字节（断言不消费）。
fn collect_required(node: &Node, out: &mut Vec<u8>) {
    fn push(out: &mut Vec<u8>, b: u8) {
        if !out.contains(&b) {
            out.push(b);
        }
    }
    match node {
        Node::Byte(b) => push(out, *b),
        Node::Concat(items) => {
            for item in items {
                collect_required(item, out);
            }
        }
        Node::Group { node, .. } => collect_required(node, out),
        Node::Repeat { node, min, .. } if *min >= 1 => collect_required(node, out),
        Node::Alt(branches) => {
            let mut common: Option<Vec<u8>> = None;
            for branch in branches {
                let mut v = Vec::new();
                collect_required(branch, &mut v);
                common = Some(match common {
                    None => v,
                    Some(c) => c.into_iter().filter(|b| v.contains(b)).collect(),
                });
            }
            if let Some(c) = common {
                for b in c {
                    push(out, b);
                }
            }
        }
        _ => {}
    }
}

// ── 编译 ──────────────────────────────────────────────────────────────────

struct Compiler {
    insts: Vec<Inst>,
}

impl Compiler {
    fn new() -> Self {
        Self { insts: Vec::new() }
    }

    fn emit(&mut self, inst: Inst) -> Result<usize, RegexError> {
        if self.insts.len() >= MAX_PROGRAM {
            return Err(RegexError {
                at: 0,
                message: "正则展开后太大（超过指令上界）；请减少量词或分组",
            });
        }
        let at = self.insts.len();
        self.insts.push(inst);
        Ok(at)
    }

    fn patch(&mut self, at: usize, a: usize, b: usize) {
        if let Inst::Split(ref mut x, ref mut y) = self.insts[at] {
            *x = a;
            *y = b;
        }
    }

    fn patch_jmp(&mut self, at: usize, target: usize) {
        if let Inst::Jmp(ref mut x) = self.insts[at] {
            *x = target;
        }
    }

    fn compile(&mut self, node: &Node) -> Result<(), RegexError> {
        match node {
            Node::Empty => Ok(()),
            Node::Byte(b) => {
                self.emit(Inst::Byte(*b))?;
                Ok(())
            }
            Node::Class(set) => {
                self.emit(Inst::Class(*set))?;
                Ok(())
            }
            Node::CodePointClass(ascii) => self.compile_codepoint_class(*ascii),
            Node::Concat(items) => {
                for item in items {
                    self.compile(item)?;
                }
                Ok(())
            }
            Node::Alt(branches) => {
                let mut jumps = Vec::new();
                for (i, branch) in branches.iter().enumerate() {
                    if i + 1 < branches.len() {
                        let split = self.emit(Inst::Split(0, 0))?;
                        let body = self.insts.len();
                        self.compile(branch)?;
                        let jmp = self.emit(Inst::Jmp(0))?;
                        jumps.push(jmp);
                        let next = self.insts.len();
                        self.patch(split, body, next);
                    } else {
                        self.compile(branch)?;
                    }
                }
                let end = self.insts.len();
                for jmp in jumps {
                    self.patch_jmp(jmp, end);
                }
                Ok(())
            }
            Node::Repeat {
                node,
                min,
                max,
                lazy,
            } => self.compile_repeat(node, *min, *max, *lazy),
            Node::Group { index, node } => {
                self.emit(Inst::Save(2 * index))?;
                self.compile(node)?;
                self.emit(Inst::Save(2 * index + 1))?;
                Ok(())
            }
            Node::Assert(a) => {
                self.emit(Inst::Assert(*a))?;
                Ok(())
            }
        }
    }

    fn compile_repeat(
        &mut self,
        node: &Node,
        min: u32,
        max: Option<u32>,
        lazy: bool,
    ) -> Result<(), RegexError> {
        for _ in 0..min {
            self.compile(node)?;
        }
        match max {
            None => {
                let split = self.emit(Inst::Split(0, 0))?;
                let body = self.insts.len();
                self.compile(node)?;
                self.emit(Inst::Jmp(split))?;
                let end = self.insts.len();
                if lazy {
                    self.patch(split, end, body);
                } else {
                    self.patch(split, body, end);
                }
            }
            Some(max) => {
                let mut splits = Vec::new();
                for _ in 0..(max.saturating_sub(min)) {
                    let split = self.emit(Inst::Split(0, 0))?;
                    let body = self.insts.len();
                    self.compile(node)?;
                    splits.push((split, body));
                }
                let end = self.insts.len();
                for (split, body) in splits {
                    if lazy {
                        self.patch(split, end, body);
                    } else {
                        self.patch(split, body, end);
                    }
                }
            }
        }
        Ok(())
    }

    /// `.` / `[^…]` / `\D \W \S`：匹配**一个 UTF-8 字符**。
    ///
    /// 编译成一个按优先级排列的分支：ASCII 一个字节 → 2 字节 → 3 字节 →
    /// 4 字节 → 非法字节的单字节兜底。合法的长序列排在前面，所以 `.` 不会把
    /// 一个汉字拆成三段。
    fn compile_codepoint_class(&mut self, ascii: [u64; 4]) -> Result<(), RegexError> {
        let mut branches = Vec::new();
        let mut ascii_only = [0u64; 4];
        for b in 0..=127u8 {
            if set_has(&ascii, b) {
                set_add(&mut ascii_only, b);
            }
        }
        let has_ascii = ascii_only.iter().any(|&v| v != 0);
        if has_ascii {
            branches.push(Node::Class(ascii_only));
        }
        let lead2 = {
            let mut s = [0u64; 4];
            set_range(&mut s, 0xC2, 0xDF);
            s
        };
        let lead3 = {
            let mut s = [0u64; 4];
            set_range(&mut s, 0xE0, 0xEF);
            s
        };
        let lead4 = {
            let mut s = [0u64; 4];
            set_range(&mut s, 0xF0, 0xF4);
            s
        };
        let cont = {
            let mut s = [0u64; 4];
            set_range(&mut s, 0x80, 0xBF);
            s
        };
        branches.push(Node::Concat(vec![
            Node::Class(lead2),
            Node::Class(cont),
        ]));
        branches.push(Node::Concat(vec![
            Node::Class(lead3),
            Node::Class(cont),
            Node::Class(cont),
        ]));
        branches.push(Node::Concat(vec![
            Node::Class(lead4),
            Node::Class(cont),
            Node::Class(cont),
            Node::Class(cont),
        ]));
        // 非法字节 / 孤立续字节的兜底（单字节）。它排在最后，合法序列优先。
        branches.push(Node::Class(non_ascii_set()));
        self.compile(&Node::Alt(branches))
    }
}

/// 从程序入口求出「可能的首字节」集合。
fn first_set(insts: &[Inst]) -> [u64; 4] {
    let mut set = [0u64; 4];
    let mut seen = vec![false; insts.len()];
    let mut stack = vec![0usize];
    while let Some(pc) = stack.pop() {
        if pc >= insts.len() || seen[pc] {
            continue;
        }
        seen[pc] = true;
        match insts[pc] {
            Inst::Byte(b) => set_add(&mut set, b),
            Inst::Class(c) => set_or(&mut set, &c),
            Inst::Split(a, b) => {
                stack.push(b);
                stack.push(a);
            }
            Inst::Jmp(a) => stack.push(a),
            Inst::Save(_) | Inst::Assert(_) => stack.push(pc + 1),
            Inst::Match => {}
        }
    }
    set
}

#[cfg(test)]
mod tests;
