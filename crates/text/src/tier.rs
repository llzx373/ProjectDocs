//! **四档降级**（SPEC §8.2）—— 纯决策，没有任何 UI 或 IO 依赖。
//!
//! # SPEC §8.2 的四档，逐条对照
//!
//! | 档位 | 触发条件 | SPEC 里的行为（阶段二实现） |
//! |---|---|---|
//! | [`Tier::Full`] | `< 20 MB` **且** `< 30 万行` | 完整高亮 |
//! | [`Tier::Viewport`] | `< 200 MB` | 只高亮可见区，限制回扫 |
//! | [`Tier::Structural`] | `≥ 200 MB` **或** `≥ 200 万行` | 仅结构色（关键字/字符串/注释）|
//! | [`Tier::Plain`] | 用户手动 / 超长行 | 不着色 |
//!
//! 表格里有三处**互相重叠**的格子，本模块把它们裁决成一条确定的判定顺序，
//! 顺序本身是契约（每一处都有单测钉住）：
//!
//! 1. **`≥ 200 MB` 或 `≥ 200 万行` → 结构**。这一条压过下面所有条：SPEC 把「或」
//!    写在触发条件里，意味着「1 万行的 300 MB 文件」与「300 万行的 3 MB 文件」
//!    都必须落到结构档 —— 前者行数少，后者的字节数远小于 20 MB。
//! 2. **`< 200 MB` → 视口**（SPEC 的原文就是这个条件，没有别的限定）。
//! 3. **`< 20 MB` 且 `< 30 万行` → 完整**。「且」是 SPEC 的原话：「19 MB 但 40 万行」
//!    的行数条件不满足，按表就只能是视口 —— 一个 19 MB 的文件里挤 40 万行，
//!    说明可见区的高亮回扫代价已经不在「完整」这一档的预算内。
//! 4. **剩下的（20–200 MB 且 < 200 万行）→ 视口**。
//!
//! 于是判定顺序是：**结构 → 完整 → 视口**，先判最特殊的（结构），再判最严格的
//! （完整要同时满足两个上界），剩下的都归视口。这个顺序也让「完整」成为四档里
//! 唯一**需要两个条件同时成立**的档 —— 与 SPEC 表格的信息量一致。
//!
//! # 在打开时一次性决定，永不提升（SPEC §8.2 的硬约束）
//!
//! SPEC 原文：
//!
//! > 在打开时一次性决定初始档位，不自动提升（构造时决策，永不反悔）
//! > 原因：事后提升档位会触发不可预测的长耗时操作
//!
//! 本模块把这句话变成**类型上做不到**的事：
//!
//! - [`Tier::decide`] 是唯一的构造函数，它要的是**打开那一刻**的三个事实
//!   （字节数、总行数、可见区里有没有超长行）；
//! - `Tier` 没有 `set_*` / `promote` / `upgrade` 之类的方法，字段也不可变 ——
//!   外部只能「读」它；
//! - 决定之后**没有任何代码路径**能把它换回更高的档。唯一会让档位变低的是
//!   用户手动 `--tier plain`（SPEC 允许的**手动切换**），而那发生在构造之前，
//!   走的是同一个构造函数（见 [`Tier::from_manual`]）。
//!
//! 为什么「事后提升」必须被禁止，而不是「尽量别做」：档位是给阶段二的高亮引擎看的
//! 预算承诺。一旦允许「读到更好的信息就提升」，高亮引擎就必须在**任意时刻**假设
//! 「文件可能是完整档」—— 那么它在 1 GiB 文件上也得准备完整高亮的能力，而
//! 「完整高亮」的定义就是不限回扫。这条链一旦打开，「打开时间与文件大小无关」
//! 就变成了「打开时间与文件大小无关，直到某一行触发重排」。
//!
//! # 为什么「超长行」落到纯文本档
//!
//! SPEC §8.2 的纯文本档触发条件是「用户手动 / 超长行」，§8.3 又要求
//! 「行长 ≥ 2 万字符：整行不着色」。两处说的是同一件事：**一个文件里只要可见区
//! 出现了超长行，这个文件的档位就是纯文本**。判定用的 `long_lines` 由调用方从
//! [`crate::view::TextView::long_lines`] 取 —— 那是**排版时顺带看到的事实**，
//! 因此不需要为了判定去扫全文（那会违反「打开 O(1)」）。
//!
//! 代价必须说清楚：只看得到**看得见的那些行**。一个第 10 万行才出现超长行的文件，
//! 打开时会被判成完整档 —— 而 SPEC §8.3 只管「渲染这一行时不着色」，那一条在
//! [`crate::longline`] 里按行处理，与档位无关。也就是说：
//!
//! | 问题 | 谁回答 | 依据 |
//! |---|---|---|
//! | 这个文件整体能用哪一档？ | 本模块（打开时一次） | 字节数 / 行数 / **可见区**是否有超长行 |
//! | 这一行要不要着色？ | [`crate::layout::RenderedLine::is_long`]（每次排版） | 这一行自己的长度 |
//!
//! 两者不冲突：档位是文件级的预算，行标记是行级的事实。R7 不做高亮，所以行标记
//! 现在只被记录、被断言，等阶段二来消费。

/// 长行阈值判定的**唯一常量**在 [`crate::longline::LONG_LINE_CHARS`]；这里 re-export
/// 一次，是因为档位判定与超长行判定在 SPEC 里是同一条规则的两种用法。
pub use crate::longline::LONG_LINE_CHARS;

/// MB 的判定单位。
///
/// **用 MiB（1024³）而不是十进制 MB**：SPEC 的「20 MB / 200 MB」是工程口径的
/// 近似值，而本项目所有与文件大小有关的阈值（`SPILL_THRESHOLD_BYTES` 的 2 GiB、
/// L1 步长 64 MiB、`FIRST_SCREEN_READ_BYTES` 64 KiB）都是 2 的幂。判据与它们保持
/// 同一套单位，才能让「199 MB → 视口、200 MB → 结构」这条边界在**同一份代码里**
/// 只有一种解释。十进制与二进制在这里最多差 4.9%，而边界两侧的行为完全不同 ——
/// 所以单位必须写死并单测（`boundary_*` 那一组）。
const MIB: u64 = 1024 * 1024;

/// 「完整」档的字节上界：20 MB（不含）。
pub const FULL_MAX_BYTES: u64 = 20 * MIB;

/// 「完整」档的行数上界：30 万行（不含）。
pub const FULL_MAX_LINES: u64 = 300_000;

/// 「视口」档的字节上界：200 MB（不含）。
pub const VIEWPORT_MAX_BYTES: u64 = 200 * MIB;

/// 「结构」档的行数下界：200 万行（含）。
pub const STRUCTURAL_MIN_LINES: u64 = 2_000_000;

/// SPEC §8.2 的四个档位。
///
/// # 为什么 `Ord` 要手工实现（而不是 `#[derive(PartialOrd, Ord)]`）
///
/// 派生出来的顺序是**声明顺序**：`Full < Viewport < Structural < Plain`，与
/// 「档位强度」正好相反。阶段二要写 `if new > old { 拒绝提升档位 }`，那种写法在
/// 派生顺序下会**恰好反过来**，而且**不会让任何测试失败** —— 它只会让那条断言
/// 永远为真，也就是永远没在检查。
///
/// 所以这里手工实现比较，让 **`Greater` = 更强的档**（`Tier::Full > Tier::Structural`），
/// 并用单测 `tier_order_goes_from_full_to_plain` 把方向钉死。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// 完整高亮：`< 20 MB` 且 `< 30 万行`。
    Full,
    /// 只高亮可见区（限制回扫）：`< 200 MB` 且不到 200 万行。
    Viewport,
    /// 仅结构色：`≥ 200 MB` 或 `≥ 200 万行`。
    Structural,
    /// 不着色：用户手动指定，或可见区里有超长行。
    Plain,
}

impl Tier {
    /// 档位强度：数字越大档位越强（`Full` = 3 … `Plain` = 0）。
    pub const fn strength(self) -> u8 {
        match self {
            Tier::Plain => 0,
            Tier::Structural => 1,
            Tier::Viewport => 2,
            Tier::Full => 3,
        }
    }
}

impl PartialOrd for Tier {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Tier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.strength().cmp(&other.strength())
    }
}

impl Tier {
    /// **打开时一次性决定档位**（SPEC §8.2）。这是 `Tier` 唯一的自动构造函数。
    ///
    /// # 参数
    ///
    /// - `file_len`：文件字节数（来自 `Document::len()`，不是 `stat` 的缓存值 ——
    ///   打开后两者不等时以 `Document` 为准）。
    /// - `total_lines`：总行数。`Some(n)` 表示**精确**（索引已完成或侧车命中）；
    ///   `None` 表示还不知道（后台还在建，或 `--no-index`）。
    ///
    ///   `None` 时**不按行数判**，只按字节数判 —— 这是「打开不读全文」的直接后果：
    ///   数行要扫全文，而打开路径不许扫。SPEC §5.2 已经为这件事定了口径
    ///   （无索引时行号是估算值），本函数沿着同一条口径：**没有的事实不拿来判**。
    ///   于是 8 MiB / 300 万行的文件在 `--no-index` 下会先被当成完整档然后被
    ///   `long_lines` 与 `--tier` 兜住 —— 这是取舍，不是漏洞，注释在此备案。
    ///   实际使用中索引的侧车命中或后台完成后的 `total_lines()` 都会给出精确值
    ///   （`OpenResult` 在首帧之后用 [`Tier::decide`] 的**同一个口径**复核过，
    ///   见 `crates/shell/src/app.rs` 的 `tier_for_open`）。
    /// - `long_lines`：**可见区里**是否出现了超长行（≥ [`LONG_LINE_CHARS`] 字符）。
    ///   由首屏排版顺带产出（[`crate::view::TextView::long_lines`]），不为了判定
    ///   去扫全文。
    ///
    /// # 「永不提升」的可执行形式
    ///
    /// 本函数没有 `&mut self`、没有返回值以外的出口，`Tier` 也没有任何 `set_*` ——
    /// 决定之后要靠「再调一次 `decide` 得到一个**新值**」才能改变，
    /// 而调用点只允许出现在打开路径上（单测 `tier_cannot_be_promoted_after_decision`
    /// 用「两个先后得到的不同值」把这一点说清楚：第二次调用产生的是一个**新的
    /// 决策结果**，不修改第一个）。
    pub fn decide(file_len: u64, total_lines: Option<u64>, long_lines: bool) -> Tier {
        // ── ① 结构：≥ 200 MB 或 ≥ 200 万行（行数未知时不判行数）───────────
        if file_len >= VIEWPORT_MAX_BYTES || total_lines.is_some_and(|n| n >= STRUCTURAL_MIN_LINES)
        {
            return Tier::Structural;
        }
        // ── ② 纯文本：超长行（§8.3 的「行长 ≥ 2 万字符」上升到文件级）──────
        //
        // 放在结构之后、完整之前：一个 300 MB 的文件即便可见区里没有超长行，
        // 也该是结构档（结构档已经不做完整高亮，没有「被超长行拖慢」的风险）；
        // 而一个 3 MB 的文件只要可见区有超长行，就该是纯文本档。
        if long_lines {
            return Tier::Plain;
        }
        // ── ③ 完整：< 20 MB **且** < 30 万行（两个条件都要）───────────────
        //
        // 行数未知（`None`）时这一条只能看字节数：没有的事实不判。
        // 写法用 `map_or` 而不是 `is_none_or`：后者 1.82 才稳定，而本 workspace 的
        // MSRV 是 1.80（`Cargo.toml` 的 `rust-version`，clippy 的 `incompatible_msrv` 在守）。
        let lines_ok = total_lines.map_or(true, |n| n < FULL_MAX_LINES);
        if file_len < FULL_MAX_BYTES && lines_ok {
            return Tier::Full;
        }
        // ── ④ 剩下的（20–200 MB，或行数 ≥ 30 万但 < 200 万）→ 视口 ─────────
        Tier::Viewport
    }

    /// 用户手动指定档位（`--tier <full|viewport|structural|plain>`）。
    ///
    /// SPEC §8.2 允许「用户可手动切换」，这是**唯一**能把档位改到 `decide` 之外的
    /// 地方的途径。它同样在打开时一次性生效：手动值不会被任何自动判定覆盖，
    /// 也不会在运行期改变。
    ///
    /// 为什么手动值可以**高于**自动判定的档位：用户比我们更了解他要打开的东西
    /// （也可能只是想在 1 GiB 文件上立刻看到结构色的观感）。风险由用户承担，
    /// 而「永不自动提升」这条约束针对的是**我们**偷偷做决定，不是用户的手。
    pub const fn from_manual(tier: Tier) -> Tier {
        tier
    }

    /// 档位名（状态栏与基准共用**同一个**字符串，避免两处各写一份而漂移）。
    ///
    /// 状态栏显示 `[完整]` 这类带方括号的形式，方括号由调用方加 —— 名字本身不带，
    /// 因为 `--tier` 的参数、基准的 JSON 字段、`--startuptime` 的报告都用**不带
    /// 方括号**的这一份。
    pub const fn name(self) -> &'static str {
        match self {
            Tier::Full => "完整",
            Tier::Viewport => "视口",
            Tier::Structural => "结构",
            Tier::Plain => "纯文本",
        }
    }

    /// `--tier` 参数与基准 JSON 用的 ASCII 名（`"structural"` 等）。
    ///
    /// 与 [`name`](Self::name) 分开：中文名是**给人看**的（状态栏），ASCII 名是
    /// **给脚本看**的（命令行、JSON）。两者必须同时存在，因为状态栏不能显示
    /// `[structural]`（七段并排时它比 `[结构]` 多 8 个码元），而 JSON 里出现中文
    /// 会让 `grep '"tier":"structural"'` 这类用法失效。
    pub const fn ascii(self) -> &'static str {
        match self {
            Tier::Full => "full",
            Tier::Viewport => "viewport",
            Tier::Structural => "structural",
            Tier::Plain => "plain",
        }
    }

    /// 状态栏里那一段（带方括号）。
    pub fn status_segment(self) -> String {
        format!("[{}]", self.name())
    }

    /// 解析 `--tier` 的取值（只认 [`ascii`](Self::ascii) 的四个名字）。
    ///
    /// 大小写不敏感：命令行上 `--tier STRUCTURAL` 与 `--tier structural` 是同一件事。
    pub fn parse(s: &str) -> Option<Tier> {
        match s.to_ascii_lowercase().as_str() {
            "full" => Some(Tier::Full),
            "viewport" => Some(Tier::Viewport),
            "structural" => Some(Tier::Structural),
            "plain" => Some(Tier::Plain),
            _ => None,
        }
    }

    /// 这一档是否要给正文着色（阶段二的高亮引擎用，R7 只有纯文本一种实际行为）。
    ///
    /// 它现在**没有被生产代码调用**（R7 没有高亮），存在的意义是把 SPEC §8.2
    /// 的「行为」一列写成可断言的函数，而不是留在文档里等人误读。
    pub const fn colours(self) -> bool {
        !matches!(self, Tier::Plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 MB = 1 MiB。写成函数是为了让测试里的数字一眼能对回常量。
    const fn mb(n: u64) -> u64 {
        n * MIB
    }

    // ── 结构档的边界：199 MB / 200 MB ──────────────────────────────────────

    #[test]
    fn boundary_200mb_decides_structural() {
        assert_eq!(Tier::decide(mb(199), None, false), Tier::Viewport);
        assert_eq!(Tier::decide(mb(200) - 1, None, false), Tier::Viewport);
        assert_eq!(Tier::decide(mb(200), None, false), Tier::Structural);
        assert_eq!(Tier::decide(mb(200) + 1, None, false), Tier::Structural);
        // 1 GiB（验收里的 s1g.bin）必须落在结构档。
        assert_eq!(Tier::decide(1_073_741_824, None, false), Tier::Structural);
    }

    #[test]
    fn boundary_2m_lines_decides_structural() {
        // SPEC 写的是「≥ 200 万行」：199.9999 万行仍是视口，200 万行整就进结构。
        assert_eq!(
            Tier::decide(mb(1), Some(STRUCTURAL_MIN_LINES - 1), false),
            Tier::Viewport
        );
        assert_eq!(
            Tier::decide(mb(1), Some(STRUCTURAL_MIN_LINES), false),
            Tier::Structural
        );
    }

    #[test]
    fn few_lines_but_huge_file_is_structural() {
        // SPEC 的「或」：字节数达标就够了，行数少不能把它拉回视口。
        assert_eq!(Tier::decide(mb(300), Some(10), false), Tier::Structural);
    }

    #[test]
    fn many_lines_but_tiny_file_is_structural() {
        // 反过来：行数达标就够了，字节数远小于 20 MB 也不能是完整档。
        // 这是 SPEC 表格里最容易漏的一条 —— 「完整」要求**两个**上界同时成立。
        assert_eq!(
            Tier::decide(3 * MIB, Some(3_000_000), false),
            Tier::Structural
        );
    }

    // ── 完整档的边界：19 MB / 20 MB、30 万行 ───────────────────────────────

    #[test]
    fn boundary_20mb_decides_viewport() {
        assert_eq!(Tier::decide(mb(19), None, false), Tier::Full);
        assert_eq!(Tier::decide(mb(20) - 1, None, false), Tier::Full);
        assert_eq!(Tier::decide(mb(20), None, false), Tier::Viewport);
        assert_eq!(Tier::decide(mb(21), None, false), Tier::Viewport);
        // 8 MiB（验收里的 s8m.bin）必须是完整档。
        assert_eq!(Tier::decide(8_388_608, None, false), Tier::Full);
    }

    #[test]
    fn boundary_300k_lines_decides_viewport() {
        assert_eq!(
            Tier::decide(mb(19), Some(FULL_MAX_LINES - 1), false),
            Tier::Full
        );
        // 19 MB 但正好 30 万行：行数条件不成立（SPEC 是「< 30 万行」），落到视口。
        assert_eq!(
            Tier::decide(mb(19), Some(FULL_MAX_LINES), false),
            Tier::Viewport,
            "「完整」要求字节数与行数**同时**满足上界"
        );
    }

    #[test]
    fn unknown_line_count_does_not_block_full() {
        // 行数还不知道（索引未就绪 / --no-index）：没有的事实不判，只看字节数。
        assert_eq!(Tier::decide(mb(8), None, false), Tier::Full);
        assert_eq!(Tier::decide(mb(150), None, false), Tier::Viewport);
    }

    // ── 纯文本档：超长行 ───────────────────────────────────────────────────

    #[test]
    fn long_lines_force_plain_but_only_below_structural() {
        // 小文件里看到超长行 → 纯文本（SPEC §8.2「超长行」那一栏）。
        assert_eq!(Tier::decide(mb(1), None, true), Tier::Plain);
        assert_eq!(Tier::decide(mb(19), Some(1000), true), Tier::Plain);
        // 但结构档压过它：300 MB 的文件本来就不做完整高亮，
        // 不该因为一行超长行而被再降一档（结构档已经是最省的那一档之后了）。
        assert_eq!(Tier::decide(mb(300), None, true), Tier::Structural);
        assert_eq!(
            Tier::decide(mb(1), Some(2_500_000), true),
            Tier::Structural,
            "行数 ≥ 200 万同样是结构档"
        );
    }

    #[test]
    fn no_long_line_keeps_the_size_decision() {
        assert_eq!(Tier::decide(mb(1), None, false), Tier::Full);
        assert_eq!(Tier::decide(mb(100), None, false), Tier::Viewport);
    }

    // ── 手动切换与「永不提升」─────────────────────────────────────────────

    #[test]
    fn manual_tier_is_the_only_way_to_override() {
        // 手动值原样返回：不夹、不比、不被自动判定修正。
        for t in [Tier::Full, Tier::Viewport, Tier::Structural, Tier::Plain] {
            assert_eq!(Tier::from_manual(t), t);
        }
        // 手动值**可以**高于自动判定（用户想在 1 GiB 文件上用完整档是他的权利）。
        let auto = Tier::decide(1_073_741_824, None, false);
        assert_eq!(auto, Tier::Structural);
        assert_eq!(Tier::from_manual(Tier::Full), Tier::Full);
    }

    #[test]
    fn tier_cannot_be_promoted_after_decision() {
        // 「永不提升」的可执行形式：决定之后，`Tier` 是 `Copy` 的不可变值 ——
        // 任何「改变」都只能来自**又一次 `decide`**（一个新的决策结果），
        // 而 `decide` 的参数全是「打开那一刻的事实」，运行期拿不到也不该拿。
        let decided = Tier::decide(mb(300), None, false);
        assert_eq!(decided, Tier::Structural);
        // 1) 没有任何方法能就地改成别的档：把下面这几行试着打开，编译就会失败 ——
        //    `Tier` 没有 `promote` / `set` / `upgrade`，字段也不是 `pub`。
        //    （用一个类型层面的断言表达这条约束：除了四个变体之外没有别的值。）
        let all = [Tier::Full, Tier::Viewport, Tier::Structural, Tier::Plain];
        assert!(all.contains(&decided));
        // 2) 同一个输入永远得到同一个结果：决定是**纯函数**，不会有「第二次更高」。
        for _ in 0..8 {
            assert_eq!(Tier::decide(mb(300), None, false), decided);
        }
        // 3) 唯一能让档位变低的手动途径必须在**构造之前**用（`from_manual`），
        //    它不会回头修改已经决定的值。
        let plain = Tier::from_manual(Tier::Plain);
        assert_eq!(decided, Tier::Structural, "旧值不受新决策影响");
        assert_eq!(plain, Tier::Plain);
    }

    #[test]
    fn tier_order_goes_from_full_to_plain() {
        // `Ord` 的顺序就是「档位从高到低」，阶段二用它做「不得提升」的断言。
        assert!(Tier::Full > Tier::Viewport);
        assert!(Tier::Viewport > Tier::Structural);
        assert!(Tier::Structural > Tier::Plain);
    }

    // ── 名字与解析 ─────────────────────────────────────────────────────────

    #[test]
    fn names_are_stable_contract() {
        // 中文名进状态栏（方括号由 `status_segment` 加），ASCII 名进命令行与 JSON。
        // 两者都是跨工具契约：改了就会让截图比对与 `grep '"tier":"structural"'` 失效。
        assert_eq!(Tier::Full.name(), "完整");
        assert_eq!(Tier::Viewport.name(), "视口");
        assert_eq!(Tier::Structural.name(), "结构");
        assert_eq!(Tier::Plain.name(), "纯文本");
        assert_eq!(Tier::Structural.status_segment(), "[结构]");
        assert_eq!(Tier::Full.ascii(), "full");
        assert_eq!(Tier::Viewport.ascii(), "viewport");
        assert_eq!(Tier::Structural.ascii(), "structural");
        assert_eq!(Tier::Plain.ascii(), "plain");
    }

    #[test]
    fn parse_accepts_the_four_names_and_nothing_else() {
        for t in [Tier::Full, Tier::Viewport, Tier::Structural, Tier::Plain] {
            assert_eq!(Tier::parse(t.ascii()), Some(t));
            assert_eq!(Tier::parse(&t.ascii().to_ascii_uppercase()), Some(t));
        }
        assert_eq!(Tier::parse("中"), None);
        assert_eq!(Tier::parse(""), None);
        assert_eq!(Tier::parse("struct"), None);
    }

    #[test]
    fn only_plain_refuses_to_colour() {
        assert!(Tier::Full.colours());
        assert!(Tier::Viewport.colours());
        assert!(Tier::Structural.colours());
        assert!(!Tier::Plain.colours());
    }
}
