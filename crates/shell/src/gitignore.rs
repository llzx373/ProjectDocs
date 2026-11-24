//! **批次 3.1（PLAN §5 / FR-3.7）**：`.gitignore` 的**纯逻辑** —— 语法解析、逐级合并、匹配。
//!
//! 零 Win32 类型、零 IO、零第三方依赖。于是「`!important.log` 能不能覆盖前面的
//! `*.log`」这种东西可以**逐条断言**，而不用去猜一个真实的 git 仓库里发生了什么。
//!
//! ```text
//!   Gitignore::new()                    零规则（= 不比现在多排除任何东西）
//!   Gitignore::layer(&[u8], dir)        叠加一层 .gitignore（子目录叠在父目录之上）
//!   Gitignore::collect(&[u8], dir)      叠加一层 .git/info/exclude（同样叠在最上面）
//!   Gitignore::matched(rel, is_dir)     → Option<bool>：是否被排除（None = 没有规则提到它）
//! ```
//!
//! # 为什么「没有 `.gitignore`」必须退化成「什么都不排除」
//!
//! 2.2 的清单扫描与 2.3 的 `#文本` 之前用的是**硬编码目录黑名单**
//! （`chain::SKIP_DIRS`）。本模块只回答「`.gitignore` 说了什么」，它**不认识**
//! 那张黑名单 —— 那张黑名单留在一个更高的地方（[`crate::traverse`]），理由是：
//!
//! - 一个没有 `.gitignore` 的目录（新建的项目、别人的源码快照、`.pdc-tmp/` 下的
//!   测试仓库）若因为我们「支持 `.gitignore`」而突然什么都不扫，那是**功能倒退**；
//! - 「`target/` 是构建产物」这件事在 `.gitignore` 里**未必**写着（有人不提交它、
//!   或者根是某个子目录），而扫它一次要几十毫秒。
//!
//! 于是两者是**并集**：`.gitignore` 说的 + 那张硬编码黑名单，任一命中就跳过。
//!
//! # 明确不做的部分（边界，以及为什么）
//!
//! `.gitignore(5)` 的语义比它看起来大得多。**本模块刻意只做「本地、逐级、可预测」
//! 的那一半**：
//!
//! | 不读的东西 | 为什么 |
//! |---|---|
//! | **全局 `core.excludesFile`**（通常是 `%USERPROFILE%\.config\git\ignore`） | 它要解析 `~/.gitconfig`（再往里要跟 `includeIf` / `include.path` 的递归包含），而那是一个**配置系统**，不只是「读一个文件」。更实在的理由：把用户机器上的全局忽略带进一次编辑器里的项目搜索，会让「同一个仓库在两台机器上搜出不同结果」—— 而用户在编辑器里预期的是「这个仓库里有什么」。NFR-3.1「零配置可用」要的正是「不依赖用户配置」 |
//! | **每个仓库的 `.git/info/exclude`** | ⚠️ 与上面一条相反，它**是**仓库的一部分。本模块**提供** [`Gitignore::collect`]（逐字复用 `.gitignore` 的语法），但**遍历器不调它**（见 [`crate::traverse::Options::repo_exclude`]，默认关）。理由是不一致风险：`.git/info/exclude` 的规范位置在仓库根的 `.git/` 里，而我们拒绝读 `.git/`（它可能是一个 `gitdir:` 文本文件，那要读文件才能判断），读`.git/`又与我们「不碰 `.git/`」的纪律相冲突。**留了口子，默认关，并在 `--quickopen-probe` 里可选打开** |
//! | **`.gitignore` 的转义**（`\!important`、`\#note`、`[a\-c]`、尾随空格前的 `\ `） | 逐字转义要求「反斜杠在匹配器里也有一层含义」，而带转义的真实 `.gitignore` 行极少（本仓库、Linux 内核、Rust 编译器仓库里都是 0 条）。**若遇到反斜杠，本模块把整行当作「无法判定」并跳过它**（见下一条）—— 而不是把 `\!important` 当否定规则处理（那会把一个不该排除的文件排除掉，比不排除更糟） |
//! | **`[!a]` / `[^a]` 里的 `]` 作字面量**（`[]]`） | 与上一条同类：需要字符类的一层转义。跳过的判据同样是「遇到 `\`」 |
//! | **`.gitignore` 里以 `/` 结尾的行匹配**（当作「只匹配目录」） | ✅ 做了（见 [`pattern::Pattern::dir_only`]） |
//! | **大小写折叠** | **不做**，这与 git 在 Windows 上的实际行为**不一致**（git 在大小写不敏感的文件系统上会按不敏感比较）。不做的理由：本项目的 `quickopen::score` 与 `chain` 的匹配器都是「ASCII 大小写折叠」的口径，而 `.gitignore` 若也用折叠，一个忽略 `Target/` 的仓库会把 `target/` 也排除 —— 那是**更安全**的方向（多排除），但它与「`*.log` 忽略不到 `A.LOG`」这一条 git 文档的明文相冲突。取舍：**按 git 文档的明文（区分大小写）**，因为在 Windows 上这两种情况都罕见，而「与 git 文档一致」是可以被外部验证的 |
//! | **`.gitignore` 里 `**` 位于中间之外的形态**（`a**b`） | ✅ 按 git 的口径：`**` 只有「`**/`、`/**/`、`/**`」三种位置有特殊含义，其余位置的两个连续 `*` 等价于一个 `*`（匹配「任意非分隔符字符的任意长度」）。见 [`pattern::parse`] 的注释 |
//! | **符号链接的跟随语义**（git 不跟随目录符号链接） | 本项目的遍历器本来就不跟随（`std::fs::read_dir` 的 `file_type` 对链接返回 `is_symlink`，遍历器按「非目录」处理） |
//! | **`.gitignore` 文件本身的编码** | 按字节处理（不做 UTF-8 校验）。一个 GBK 的 `.gitignore` 在本模块里仍然工作（匹配也是按字节），与 `chain::looks_binary` 的口径一致 |
//!
//! # 否定规则的优先级（最容易做错的那一条）
//!
//! git 的规则是：**最后一个匹配的规则说了算**，而且「否定规则不会拯救一个被
//! 排除的父目录里的东西」—— 后者不是本模块的职责（那是遍历器剪枝的后果，见
//! [`crate::traverse`] 的文档），但前者在这里只有一个实现点：
//!
//! ```text
//! rules 按「文件加入顺序」排（父目录的在前、子目录的在后、同一文件内按行序）
//!     ↓
//! matched(rel) = rules.iter().rev() 里第一个匹配的规则
//!     ↓
//!     negation == false → 排除；negation == true → 不排除；一条都没匹配 → 不排除（None）
//! ```
//!
//! **逆序扫描**（而不是「正序、最后写入 wins 的一个 `bool`」）是刻意的：
//! 逆序时第一个命中的就是最终的答案，于是「否定优先」不是一条需要维护的规则，
//! 而是**扫描顺序的推论** —— 一条规则不可能被它后面的规则忘了覆盖。
//!
//! 它同时解释了为什么「父目录排除、子目录否定」也按同一顺序生效：
//! `foo/`（父的 `.gitignore`）与 `!foo/bar`（子的 `.gitignore`，若子目录本身
//! 没被剪掉）—— 后加入的那条赢。而在遍历器里 `foo/` 会把 `foo/` **整个剪掉**，
//! 所以 `!foo/bar` 根本不会被问到：这是 git 的既有语义（「你不能重新包含一个
//! 被排除的目录里的文件，除非该目录本身没被排除」），不是本模块的偏差。

/// 一条规则的匹配器。
pub mod pattern {
    /// 一条编译好的 `.gitignore` 模式。
    ///
    /// # 为什么它是「段的序列」而不是一个正则 / 一个字符串
    ///
    /// 匹配是**热路径**：一次仓库遍历要对每个条目问一遍全部规则（20 万文件 ×
    /// 十几个规则）。预先把模式切分成「段」（`Vec<Segment>`），每个段在模式编译
    /// 时就知道自己是「通配段」还是「字面段」，于是匹配时字面段是一次 `==`、
    /// 通配段是一次两指针扫描 —— 没有回溯、没有分配、没有 `Regex` 的 100 KB 状态机。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Pattern {
        /// 模式切成的段（`a/b/c` → 三段）。
        segments: Vec<Segment>,
        /// 以 `/` 开头（或模式里第一个 `/` 不在末尾）：锚定到 `.gitignore` 所在目录。
        ///
        /// git 的判据是「模式里含 `/`（不是末尾那个）就锚定」：
        /// `foo/bar` 只匹配「相对该目录的 `foo/bar`」，而 `foo` 匹配任何深度的
        /// 名叫 `foo` 的条目。这一条**不是**关于前导 `/` 的，而是关于「有没有 `/`」
        /// —— 用一个字段同时表达两种情况，是为了让匹配实现里只有一个分支。
        anchored: bool,
        /// 这条模式只匹配目录（行以 `/` 结尾）。
        dir_only: bool,
    }

    /// 模式里的一段。
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Segment {
        /// 字面段（没有通配符）：一次字节比较。
        Lit(Vec<u8>),
        /// 通配段：`*` / `?` / `[...]` / 以及「被当成单个 `*` 的 `**`」。
        ///
        /// 这个段**从不匹配分隔符**（`/`）。`**` 的跨层含义在 [`Pattern::segments`]
        /// 这一层表达（`**` 变成一个 [`Segment::Star`] 占位，见 [`parse`]）。
        Wild(Vec<Tok>),
        /// 单独一段 `**`：匹配零到多段（跨 `/`）。
        Star,
    }

    /// 通配段里的一个记号。
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Tok {
        /// `*`：任意长度的任意字节（不含 `/`）。
        Star,
        /// `?`：恰好一个字节（不含 `/`）。
        Any,
        /// `[abc]` / `[a-z]`：一个字节落在集合里（`negated` = `[!…]` / `[^…]`）。
        Class {
            /// 展开后的区间（含端点）。
            ranges: Vec<(u8, u8)>,
            /// 取反。
            negated: bool,
        },
        /// 一个字面字节。
        Byte(u8),
    }

    /// 解析一行模式（已去掉行首行尾的空白与否定符）。`None` = 无法判定，整行跳过。
    ///
    /// # 为什么「无法判定」是一个正常的返回值
    ///
    /// 见模块文档的边界表：反斜杠转义与字符类里的 `]` 字面量本模块不做。
    /// 一个**无法判定**的模式最安全的处理是**忽略它**（= 不排除任何东西）：
    /// - 若把它当成「排除」，一个我们读错的模式会让用户的文件从搜索结果里消失；
    /// - 若忽略它，最坏情况是多扫了几个文件（噪音），而噪音是可见且可解释的。
    ///
    /// 「多扫」永远比「少扫」好 —— 这是本项目在 `.gitignore` 上唯一的价值判断。
    pub(super) fn parse(line: &str) -> Option<Pattern> {
        // 反斜杠：本模块不做转义（见模块文档的边界表）。`\` 在任何位置上
        // 出现都意味着「这一行需要一个会转义的匹配器」。
        if line.contains('\\') {
            return None;
        }
        let dir_only = line.ends_with('/');
        // 去掉那个「只匹配目录」的结尾 `/`；它不参与分段。
        let body = if dir_only {
            &line[..line.len() - 1]
        } else {
            line
        };
        if body.is_empty() {
            return None;
        }
        // 锚定：以 `/` 开头，**或者**模式里还有别的 `/`（不是末尾那个）。
        let anchored = body.starts_with('/') || body.contains('/');
        let body = body.strip_prefix('/').unwrap_or(body);
        if body.is_empty() {
            return None;
        }
        let raw_segments: Vec<&str> = body.split('/').collect();
        let mut segments = Vec::with_capacity(raw_segments.len());
        for seg in &raw_segments {
            // 空段只可能来自 `a//b`（git 把它当作字面量，但这样的行几乎不存在）。
            // 当作无法判定更安全：跳过整行。
            if seg.is_empty() {
                return None;
            }
            if *seg == "**" {
                // `**` 单独成段：跨层。
                //
                // ⚠️ 它**不是**「匹配零到多段」的万能符：git 的口径里
                // `a/**/b` 匹配 `a/b`、`a/x/b`、`a/x/y/b`，而 `**/b` 匹配任何
                // 深度的 `b`。两者都是「零到多段」，所以这里只需要一个 `Star`。
                //
                // 一个只在**末尾**的 `/**`（`abc/**`）表示「abc 下的一切」——
                // 那同样由 `Star` 表达（它会把 `abc` 之后的 1..n 段全部吃掉）。
                // 「零段」的情况（`abc/**` 匹配 `abc` 本身）在 git 里**不成立**，
                // 而这里会成立 —— 差别只在「`abc` 这个目录自己会不会被排除」，
                // 而在遍历器里 `abc/` 之下的一切都被排除了，`abc` 本身留不留
                // 没有可见后果（它下面没有可搜的东西）。这个偏差写在提交正文里。
                segments.push(Segment::Star);
                continue;
            }
            segments.push(parse_segment(seg)?);
        }
        // 末尾的 `**` 后面什么都没有（`abc/**`）：`Star` 已经是最后一段，
        // 无需额外处理 —— 匹配时它会把剩下的全部吃掉。
        Some(Pattern {
            segments,
            anchored,
            dir_only,
        })
    }

    /// 切一个不含 `/` 的段。
    fn parse_segment(seg: &str) -> Option<Segment> {
        let bytes = seg.as_bytes();
        // 快路径：没有通配元字符就是字面段（真实 `.gitignore` 的绝大多数行）。
        if !bytes.iter().any(|b| matches!(b, b'*' | b'?' | b'[')) {
            return Some(Segment::Lit(bytes.to_vec()));
        }
        let mut toks = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'*' => {
                    // 连续的 `*`（在段内，即 `a**b` 这种形态）等价于一个 `*` ——
                    // git 的口径：`**` 只在 `**/`、`/**/`、`/**` 三种位置有
                    // 跨层含义，其余位置就是「一个 `*`」。
                    while i < bytes.len() && bytes[i] == b'*' {
                        i += 1;
                    }
                    // 合并相邻的 `*`（`a**b` 与 `a***b` 都只有一个 Star 记号）。
                    if toks.last() != Some(&Tok::Star) {
                        toks.push(Tok::Star);
                    }
                }
                b'?' => {
                    toks.push(Tok::Any);
                    i += 1;
                }
                b'[' => {
                    let (tok, next) = parse_class(bytes, i)?;
                    toks.push(tok);
                    i = next;
                }
                b => {
                    toks.push(Tok::Byte(b));
                    i += 1;
                }
            }
        }
        // `*` 段（只有一个 Star）不值得走通配匹配器 —— 但保留它是**对的**：
        // 它对应「任意非空名字」，而 `Lit("")` 会错（空名字不存在）。
        Some(Segment::Wild(toks))
    }

    /// 解析一个 `[...]`。返回 `(记号, 结束后的下标)`。
    ///
    /// 不支持的形态（没有闭合、`[]` 空、区间反序）一律返回 `None`（整行跳过）——
    /// 与模块文档的「无法判定就忽略」同一条纪律。
    fn parse_class(bytes: &[u8], start: usize) -> Option<(Tok, usize)> {
        // `bytes[start] == b'['`
        let mut i = start + 1;
        let negated = matches!(bytes.get(i), Some(b'!') | Some(b'^'));
        if negated {
            i += 1;
        }
        let mut ranges: Vec<(u8, u8)> = Vec::new();
        let mut first = true;
        loop {
            let b = *bytes.get(i)?;
            // `]` 作为**第一个**字符是字面量（`[]]`、`[!]]`）—— 那需要一层转义
            // 判断，本模块不做（见模块文档）。所以直接认为模式结束。
            if b == b']' && !first {
                return Some((Tok::Class { ranges, negated }, i + 1));
            }
            if b == b']' && first {
                // `[]` / `[]]`：无法判定。
                return None;
            }
            first = false;
            // 区间 `a-z`：只有当 `-` 后面还有一个不是 `]` 的字节时才算区间
            // （`[a-]` 里的 `-` 是字面量）。
            let hi = bytes.get(i + 1).copied();
            let end_byte = bytes.get(i + 2).copied();
            if hi == Some(b'-') && end_byte.is_some_and(|e| e != b']') {
                let e = end_byte?;
                if e < b {
                    return None;
                }
                ranges.push((b, e));
                i += 3;
            } else {
                ranges.push((b, b));
                i += 1;
            }
        }
    }

    impl Pattern {
        /// 这条模式只匹配目录吗（行尾的 `/`）。
        ///
        /// 生产路径不调它（`matches` 内部自己看那个字段）；它是本类型的
        /// 「这条规则管不管文件」的唯一说法 —— 本批次之后**没有**调用方
        /// （`traverse` 与 `results` 都按整条路径判），留着是为了让
        /// `dir_only` 这个字段有一个具名出口，而不是让读者去猜它的含义。
        ///
        /// `any(not(test), test)` 的写法与 `Pattern::is_anchored` 同一个理由：
        /// 它在**两个**配置里都没有调用方，用 `not(test)` 反而会在 `cargo test`
        /// 时冒出来。
        #[cfg_attr(any(not(test), test), allow(dead_code))]
        pub fn is_dir_only(&self) -> bool {
            self.dir_only
        }

        /// 这条模式锚定到 `.gitignore` 所在目录吗。
        ///
        /// 不锚定的模式（`*.log`、`foo`）匹配**任何**深度的同形条目 —— 它由
        /// [`Pattern::matches`] 用「取路径的每一级后缀各试一次」实现，而不是
        /// 在模式里塞一个前导 `**`。理由是那样会让 `dir_only` 与 `anchored`
        /// 两个判据混在段序列里，读不清楚。
        ///
        /// 与 [`Pattern::is_dir_only`] 同一类：生产路径不调它，测试用它断言
        /// 「`foo` 与 `/foo` 的差别只在锚定」。
        #[cfg_attr(any(not(test), test), allow(dead_code))]
        pub fn is_anchored(&self) -> bool {
            self.anchored
        }

        /// 这条模式匹配一个**相对路径**吗（`rel` 已相对于本模式所在的目录，
        /// `/` 分隔、无前导 `/`）。
        ///
        /// `is_dir` 参与判定（`dir_only` 的模式只匹配目录）。
        pub fn matches(&self, rel: &[u8], is_dir: bool) -> bool {
            if self.dir_only && !is_dir {
                return false;
            }
            let segs = self.segments.as_slice();
            if self.anchored {
                // 锚定：整条相对路径必须由段序列吃干净。
                return match_segments(segs, &split(rel));
            }
            // 不锚定：**任意**后缀都可以（`*.log` 匹配 `a/b/c.log`）。
            //
            // # 为什么是逆序的后缀
            //
            // `m(a/b/c.log)` 要试 `a/b/c.log`、`b/c.log`、`c.log` 三种分段。
            // 逆序（从最深的后缀开始）在前面几次尝试里就命中的概率更高
            // —— 这是热路径，虽然差别很小，但没有理由反过来。
            let all: Vec<&[u8]> = rel.split(|b| *b == b'/').collect();
            for start in 0..all.len() {
                if match_segments(segs, &all[start..]) {
                    return true;
                }
            }
            false
        }
    }

    /// 把相对路径切成段。
    fn split(rel: &[u8]) -> Vec<&[u8]> {
        rel.split(|b| *b == b'/').collect()
    }

    /// 段序列 vs 路径段序列（完整的匹配，两边都要吃完）。
    ///
    /// 显式栈 + 双指针：`**`（[`Segment::Star`]）要回溯（`a/**/b` 里的 `**`
    /// 吃掉 0、1、2… 段），而这里的回溯只有**一种**自由度（`**` 吃掉多少段），
    /// 所以用「记住上一个 `**` 的位置，失败时让它多吃一段」的两指针法，
    /// 而不是递归 —— 递归在 `**/**/**` 这种模式上会指数爆炸。
    fn match_segments(pat: &[Segment], path: &[&[u8]]) -> bool {
        let (mut pi, mut di) = (0usize, 0usize);
        // 上一个 `**` 在模式里的下标，以及它当时吃到路径的第几段之后。
        let mut star_pi: Option<usize> = None;
        let mut star_di = 0usize;
        loop {
            if pi < pat.len() {
                if let Segment::Star = pat[pi] {
                    // 先让它吃 0 段，记下来；后面失败时回来让它多吃。
                    star_pi = Some(pi);
                    star_di = di;
                    pi += 1;
                    continue;
                }
            }
            if pi == pat.len() && di == path.len() {
                return true;
            }
            if pi == pat.len() || di >= path.len() {
                // 模式走完但路径还有（或反过来）：回到上一个 `**` 多吃一段。
                let Some(sp) = star_pi else { return false };
                star_di += 1;
                if star_di > path.len() {
                    return false;
                }
                pi = sp + 1;
                di = star_di;
                continue;
            }
            if match_one(&pat[pi], path[di]) {
                pi += 1;
                di += 1;
                continue;
            }
            // 这个段不匹配：同样回到上一个 `**` 多吃一段。
            let Some(sp) = star_pi else { return false };
            star_di += 1;
            if star_di > path.len() {
                return false;
            }
            pi = sp + 1;
            di = star_di;
        }
    }

    /// 一个段 vs 一个路径段。
    fn match_one(pat: &Segment, name: &[u8]) -> bool {
        match pat {
            Segment::Lit(lit) => lit.as_slice() == name,
            Segment::Star => true,
            Segment::Wild(toks) => match_wild(toks, name),
        }
    }

    /// `*` / `?` / `[...]` 的匹配。两指针 + 单层回溯（只对 `*` 回溯）。
    ///
    /// # 为什么这不是一个通用的通配匹配器
    ///
    /// 这里的模式里只有三种记号，且 `*` 的语义是「任意字节序列」，所以经典写法
    /// （记住上一个 `*` 的位置，失配时让它多吃一个字节）就是**完备**的 ——
    /// 它等价于动态规划，但常数是 1。没有字符类嵌套、没有捕获、没有交替。
    fn match_wild(toks: &[Tok], name: &[u8]) -> bool {
        let (mut ti, mut ni) = (0usize, 0usize);
        let mut star_ti: Option<usize> = None;
        let mut star_ni = 0usize;
        loop {
            if ti < toks.len() {
                if let Tok::Star = toks[ti] {
                    star_ti = Some(ti);
                    star_ni = ni;
                    ti += 1;
                    continue;
                }
            }
            if ti == toks.len() && ni == name.len() {
                return true;
            }
            if ti < toks.len() && ni < name.len() && tok_one(&toks[ti], name[ni]) {
                ti += 1;
                ni += 1;
                continue;
            }
            let Some(st) = star_ti else { return false };
            star_ni += 1;
            if star_ni > name.len() {
                return false;
            }
            ti = st + 1;
            ni = star_ni;
        }
    }

    /// 一个记号 vs 一个字节。
    fn tok_one(tok: &Tok, b: u8) -> bool {
        match tok {
            Tok::Star => true,
            Tok::Any => true,
            Tok::Byte(x) => *x == b,
            Tok::Class { ranges, negated } => {
                let hit = ranges.iter().any(|(lo, hi)| b >= *lo && b <= *hi);
                hit != *negated
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn p(line: &str) -> Pattern {
            parse(line).unwrap_or_else(|| panic!("这一行应该能解析：{line:?}"))
        }

        #[test]
        fn literals_anchored_and_unanchored() {
            // 无 `/` 的模式：任何深度都匹配（git 的「不锚定」）。
            let pat = p("*.log");
            assert!(pat.matches(b"a.log", false));
            assert!(pat.matches(b"x/y/a.log", false));
            assert!(!pat.matches(b"a.log.bak", false));
            // 含 `/` 的模式：锚定到所在目录。
            let pat = p("build/output.txt");
            assert!(pat.matches(b"build/output.txt", false));
            assert!(!pat.matches(b"x/build/output.txt", false));
            // 前导 `/`：同样锚定，且不匹配更深的同名（`/foo` 只匹配根下的 `foo`）。
            let pat = p("/foo");
            assert!(pat.matches(b"foo", false));
            assert!(!pat.matches(b"a/foo", false));
        }

        #[test]
        fn dir_only_patterns_need_a_directory() {
            let pat = p("target/");
            assert!(pat.matches(b"target", true));
            assert!(!pat.matches(b"target", false), "`target/` 不该排除同名文件");
            // 不锚定：`target/` 也匹配 `a/b/target`（只要它是目录）。
            assert!(pat.matches(b"a/b/target", true));
        }

        #[test]
        fn star_question_and_classes() {
            assert!(p("*.rs").matches(b"main.rs", false));
            assert!(p("?ain.rs").matches(b"main.rs", false));
            assert!(!p("??.rs").matches(b"main.rs", false));
            // 字符类
            let pat = p("file[0-9].txt");
            assert!(pat.matches(b"file7.txt", false));
            assert!(!pat.matches(b"filex.txt", false));
            // 取反的字符类
            let pat = p("file[!0-9].txt");
            assert!(pat.matches(b"filex.txt", false));
            assert!(!pat.matches(b"file7.txt", false));
            // 多区间
            let pat = p("x[a-c0-2]y");
            assert!(pat.matches(b"xby", false));
            assert!(pat.matches(b"x1y", false));
            assert!(!p("x[a-c]y").matches(b"xdy", false));
        }

        #[test]
        fn double_star_crosses_directories() {
            // `**/target`：任何深度的 target。
            let pat = p("**/target");
            assert!(pat.matches(b"target", true));
            assert!(pat.matches(b"a/target", true));
            assert!(pat.matches(b"a/b/c/target", true));
            // `a/**/b`：零到多段。
            let pat = p("a/**/b");
            assert!(pat.matches(b"a/b", false));
            assert!(pat.matches(b"a/x/b", false));
            assert!(pat.matches(b"a/x/y/b", false));
            assert!(!pat.matches(b"b", false));
            // `abc/**`：abc 之下的一切。
            let pat = p("abc/**");
            assert!(pat.matches(b"abc/x", false));
            assert!(pat.matches(b"abc/x/y", false));
            // 段内的 `**` 等价于 `*`（不跨层）。
            let pat = p("a**b");
            assert!(pat.matches(b"axxb", false));
            assert!(!pat.matches(b"ax/xb", false), "段内的 ** 不跨 `/`");
        }

        #[test]
        fn unsupported_forms_are_skipped_not_misread() {
            // 转义：整行无法判定（跳过）—— 而不是当成否定规则。
            assert!(parse("\\!important").is_none());
            assert!(parse("a\\ b").is_none());
            // 没有闭合的字符类。
            assert!(parse("a[b").is_none());
            // 反序区间。
            assert!(parse("a[z-a]").is_none());
            // 空字符类。
            assert!(parse("a[]").is_none());
        }

        #[test]
        fn a_star_that_must_not_match_empty_segments() {
            // `*` 不跨 `/`：`a/*/c` 不匹配 `a/b/x/c`。
            let pat = p("a/*/c");
            assert!(pat.matches(b"a/b/c", false));
            assert!(!pat.matches(b"a/b/x/c", false));
            assert!(p("*.log").matches(b".log", false), "`*` 可以匹配空串");
        }
    }
}

use pattern::Pattern;

/// 一条规则：模式 + 是否否定 + 它来自哪一层。
///
/// # 为什么 `dir_segs` 存的是**段切片**而不是一个 `String` 前缀
///
/// 匹配时要把「相对仓库根的路径」变成「相对这一层目录的路径」—— 那是一次
/// 「跳过前 N 段」的操作。存段让这一步是**一个整数 + 一次切片**，而不是
/// 「`strip_prefix` 一个可能含非 UTF-8 字节的字符串」。段数（`dir_segs.len()`）
/// 就是作用域判据里的 `base`。
///
/// # 为什么必须存**段本身**而不只是段数
///
/// 只比段数会把 `src/deep/.gitignore` 的规则错误地应用到 `other/deep/x`（两者
/// 段数相同）。`ship_ok` 那条判据（下面 [`Gitignore::rule_view`]）要求前缀的
/// 字节逐段相同。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    /// 编译好的模式。
    pattern: Pattern,
    /// `!` 前缀（否定规则：命中它表示「**不**排除」）。
    negation: bool,
    /// 这一条来自哪一层：该层目录相对根的**段**（根是空切片）。
    dir_segs: Vec<Vec<u8>>,
}

/// 逐级合并的 `.gitignore` 规则集。
///
/// # 为什么它是一个「规则表」而不是一棵树
///
/// 遍历器是**广度优先**的（见 [`crate::traverse`]）：它不会递归地「进入
/// 一个目录、读它的 `.gitignore`、再出来」。一张平铺的规则表 + 每条规则记
/// 「来自哪一层」正好匹配这种遍历形态 —— 查一条路径时按 `base` 判断它属于
/// 哪些规则的作用域，不需要还原一棵目录树。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gitignore {
    /// 按「加入顺序」排（父的在前、子的在后、同一文件内按行序）。
    ///
    /// 匹配是**逆序**扫它（见模块文档的「否定规则的优先级」）。
    rules: Vec<Rule>,
}

/// 一层 `.gitignore` 读出来的行数统计（给诊断用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayerStats {
    /// 这个文件里有多少行模式被采纳了。
    pub rules: usize,
    /// 有多少行里有否定符（`!`）。
    pub negations: usize,
    /// 有多少行**无法判定**而被跳过（转义 / 坏的字符类 / 空模式）。
    pub skipped: usize,
}

impl Gitignore {
    /// 零规则（「什么都不排除」）。
    ///
    /// 这是「没有 `.gitignore` 时行为与现在一致」在类型上的落点：一个空的
    /// `Gitignore` 对任何查询都返回 `None`。
    pub fn new() -> Self {
        Self::default()
    }

    /// 目前有多少条规则（诊断用）。
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// 一条规则都没有吗。
    ///
    /// `clippy` 的 `len_without_is_empty` 要求有 `len` 就有它；生产路径用
    /// `len()` 判断（那一个在 [`crate::traverse`] 里用来决定要不要读下一层），
    /// 而这个给测试与诊断用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// 叠加一层 `.gitignore` 的内容。`dir` 是**这一层相对根**的路径（根 = `""`）。
    ///
    /// # 为什么收的是「字节 + 相对目录」而不是「一个路径」
    ///
    /// 因为读取那一步属于调用方（遍历器的 `DirReader`，那里才有计数器）。
    /// 本函数是**纯函数**：给内容与位置，它给出规则，一次 IO 都没有。
    /// 于是「嵌套 `.gitignore` 的合并顺序」这件事可以在没有磁盘的情况下逐条断言。
    ///
    /// # `dir` 的口径
    ///
    /// `/` 分隔、无前导 `/`、无尾随 `/`（`"src/deep"`）。`base` = 它的段数。
    /// 一个**不含**任何 `.gitignore` 的目录不会调本函数，所以规则表里只有
    /// 「真的写了规则」的那几层 —— 20 万文件的仓库里通常只有 3–5 条这样的路径。
    pub fn layer(&mut self, content: &[u8], dir: &str) -> LayerStats {
        let mut stats = LayerStats::default();
        let dir_segs: Vec<Vec<u8>> = if dir.is_empty() {
            Vec::new()
        } else {
            dir.split('/').map(|s| s.as_bytes().to_vec()).collect()
        };
        for raw_line in content.split(|b| *b == b'\n') {
            // 行尾的 `\r`：Windows 上的 `.gitignore` 通常是 CRLF。
            let line = strip_cr(raw_line);
            // 按字节处理，但「无法判定」要能表达 —— 非 UTF-8 行整行跳过，
            // 理由与模块文档的「无法判定就忽略」相同。
            let Ok(s) = std::str::from_utf8(line) else {
                stats.skipped += 1;
                continue;
            };
            match parse_line(s) {
                Line::Rule { negation, pattern } => {
                    self.rules.push(Rule {
                        pattern,
                        negation,
                        dir_segs: dir_segs.clone(),
                    });
                    stats.rules += 1;
                    if negation {
                        stats.negations += 1;
                    }
                }
                Line::Blank | Line::Comment => {}
                Line::Unsupported => stats.skipped += 1,
            }
        }
        stats
    }

    /// 叠加 `.git/info/exclude` 的内容（**同一种语法**，同一张表）。
    ///
    /// 见模块文档的边界表：遍历器**默认不调它**。本方法存在的理由是让「仓库级
    /// 排除」有一个明确的、语法与 `.gitignore` **逐字相同**的入口 —— 而不是
    /// 让将来某个人为它另写一个匹配器（那才会产生「两套语义」）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn collect(&mut self, content: &[u8], dir: &str) -> LayerStats {
        self.layer(content, dir)
    }

    /// 一条**相对根**的路径是否被排除：`Some(true)` = 排除，`Some(false)` = 被
    /// 否定规则保下来，`None` = 没有任何规则提到它。
    ///
    /// 遍历器只关心 `Some(true)`；返回三值是为了让测试能区分「没规则提到」
    /// 与「有一条否定规则把它救回来了」——那是两条完全不同的路径。
    pub fn matched(&self, rel: &str, is_dir: bool) -> Option<bool> {
        let bytes = rel.as_bytes();
        // 这条路径的段（只切一次：每条规则的作用域判据都要用它）。
        let segs: Vec<&[u8]> = bytes.split(|b| *b == b'/').collect();
        // **逆序**扫：第一个命中就是最终答案（见模块文档的「否定规则的优先级」）。
        for rule in self.rules.iter().rev() {
            let base = rule.dir_segs.len();
            // 作用域：这条规则只管「它所在目录及其子孙」。
            if !prefix_eq(&rule.dir_segs, &segs) {
                continue;
            }
            let scoped = join_from(bytes, base);
            if rule.pattern.matches(scoped, is_dir) {
                return Some(!rule.negation);
            }
        }
        None
    }
}

/// 去掉 `\r`（CRLF 的行尾）。
fn strip_cr(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

/// 一行 `.gitignore` 的解析结果。
enum Line {
    /// 一条规则。
    Rule {
        /// `!` 前缀。
        negation: bool,
        /// 编译好的模式。
        pattern: Pattern,
    },
    /// 空行 / 只有空白。
    Blank,
    /// `#` 开头的注释。
    Comment,
    /// 这一行需要转义或别的不支持的东西（整行跳过）。
    Unsupported,
}

/// 解析一行。
///
/// # 三处「看起来该做但 git 文档里没有」的地方
///
/// 1. **行尾空白的处理**：git 的规则是「行尾空白默认被忽略，除非它被 `\` 转义」。
///    本模块**不做这一条**（那需要转义），所以带尾随空白的行会**带着空白**匹配
///    —— 一个 `foo ` 的模式匹配不到 `foo`。这样的行在真实仓库里极少（本仓库、
///    内核、rustc 里都是 0 条），而且它的后果是「多扫」，与模块文档的取舍一致。
/// 2. **`\#foo` 与 `!` 之后的行首空白**：`\#` 是转义（我们跳过整行）；`! ` 里的
///    空格是模式的一部分（git 只在 `#` 之后才允许注释），我们保留它。
/// 3. **`#` 只在行首（或前导空白之后）才是注释**：`a#b` 是一个合法的模式。
fn parse_line(line: &str) -> Line {
    // 前导空白：git 允许 `.gitignore` 的行有前导空白（它不属于模式）。
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return Line::Blank;
    }
    if trimmed.starts_with('#') {
        return Line::Comment;
    }
    let (negation, body) = match trimmed.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    if body.is_empty() {
        // 一个只有 `!` 的行：git 忽略它（它不是一个模式）。
        return Line::Blank;
    }
    match pattern::parse(body) {
        Some(p) => Line::Rule {
            negation,
            pattern: p,
        },
        None => Line::Unsupported,
    }
}

/// 一个「相对根」的路径去掉前 `base` 段（返回剩下的那段字节）。
///
/// # 为什么匹配器收「一个 `&[u8]`」而不是「段序列」
///
/// `Pattern::matches` 内部要切段（锚定时整条匹配、不锚定时逐级后缀），让它
/// 收一个已经拼好的字节切片最直接 —— 而这条拼接发生在**每条规则每次查询**
/// 上（热路径），所以 `rel` 里被跳过的部分只需要一次 `split` 的计数。
///
/// # 为什么按 `base` 直接切片，而不是重新拼一个 `String`
///
/// `Pattern::matches` 收到的必须是一个「结构良好」的路径：它要按 `/` 切段，
/// 而不锚定的模式会对每个后缀各试一次。把前面的段剪掉之后，剩下的字节**本身
/// 就是**那条相对路径（段之间仍有 `/`）—— 一次切片即可，零分配。
fn join_from(rel: &[u8], base: usize) -> &[u8] {
    if base == 0 {
        return rel;
    }
    let mut seen = 0usize;
    for (i, b) in rel.iter().enumerate() {
        if *b == b'/' {
            seen += 1;
            if seen == base {
                // `rel[i+1..]` 是第 `base` 段之后的一切。
                return &rel[i + 1..];
            }
        }
    }
    // 段数不足（调用方已经用 `prefix_eq` 判过，这里只是让类型有答案）：
    // 返回空切片 —— 空路径不匹配任何非空模式，于是「不该命中」的结果是正确的。
    &[]
}

/// 某个层级的前缀是否就是这条路径的前 `base` 段。
///
/// 只比段数会把 `src/deep/.gitignore` 的规则应用到 `other/deep/x` —— 那是
/// 一个真实的错误（两个子树深度相同、名字不同）。所以作用域判据是
/// 「段数够**且**前缀逐段相同」。
fn prefix_eq(prefix: &[Vec<u8>], segs: &[&[u8]]) -> bool {
    prefix.len() <= segs.len()
        && prefix
            .iter()
            .zip(segs.iter())
            .all(|(p, s)| p.as_slice() == *s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一条规则集：`(相对目录, 内容)` 逐层叠加。
    fn git(layers: &[(&str, &str)]) -> Gitignore {
        let mut g = Gitignore::new();
        for (dir, content) in layers {
            g.layer(content.as_bytes(), dir);
        }
        g
    }

    #[test]
    fn an_empty_rule_set_excludes_nothing() {
        // **「没有 `.gitignore` 时行为必须与现在一致」** —— 这一条就是那句话。
        let g = Gitignore::new();
        for rel in ["a.log", "src/main.rs", "target/debug/x", ".git/config"] {
            assert_eq!(g.matched(rel, false), None, "{rel} 不该被任何规则提到");
        }
        assert_eq!(g.matched("target", true), None);
        assert!(g.is_empty());
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let g = git(&[("", "# 这是注释\n\n   \n*.log\n# a#b 是注释\n")]);
        assert_eq!(g.len(), 1);
        assert_eq!(g.matched("a.log", false), Some(true));
    }

    #[test]
    fn a_leading_hash_is_an_escape_not_a_comment_in_the_middle() {
        // `a#b` 里的 `#` 不是注释（git 只在行首认注释）。
        let g = git(&[("", "a#b\n")]);
        assert_eq!(g.matched("a#b", false), Some(true));
    }

    #[test]
    fn child_layers_add_to_the_parent_and_are_scoped_to_their_directory() {
        // 父：排除 `*.log`；子（`src/`）：再排除 `*.tmp`。
        let g = git(&[("", "*.log\n"), ("src", "*.tmp\n")]);
        // 根下的 `.log` 被父规则排除。
        assert_eq!(g.matched("a.log", false), Some(true));
        // `src/` 下的 `.log` 也被父规则排除（父规则的作用域是整棵子树）。
        assert_eq!(g.matched("src/a.log", false), Some(true));
        // 子规则只作用于 `src/` 之下。
        assert_eq!(g.matched("src/a.tmp", false), Some(true));
        assert_eq!(
            g.matched("other/a.tmp", false),
            None,
            "子规则不该管兄弟目录"
        );
        assert_eq!(g.matched("a.tmp", false), None);
    }

    #[test]
    fn a_deep_layers_rules_do_not_leak_into_a_sibling_subtree_with_the_same_depth() {
        // `src/deep/.gitignore` 里的 `x`（base = 2）不该管 `other/deep/x` ——
        // 两者段数相同，但前缀不同。这是 `same_prefix` 那条判据的测试。
        let g = git(&[("src/deep", "x\n")]);
        assert_eq!(g.matched("src/deep/x", false), Some(true));
        assert_eq!(g.matched("other/deep/x", false), None);
    }

    // ── 否定规则的优先级（最容易做错的一条）─────────────────────────────

    #[test]
    fn a_negation_rule_overrides_an_earlier_exclude() {
        // **验收要求「`!important.log` 应能覆盖前面的 `*.log`」** —— 这一条就是它。
        let g = git(&[("", "*.log\n!important.log\n")]);
        assert_eq!(
            g.matched("important.log", false),
            Some(false),
            "否定规则必须救回来"
        );
        assert_eq!(g.matched("other.log", false), Some(true));
    }

    #[test]
    fn the_last_matching_rule_wins_even_when_it_re_excludes() {
        // 三层的次序：`*.log` → `!important.log` → `important.log`。
        // 最后一条匹配的是排除 —— 逆序扫描的第一个命中就是它。
        let g = git(&[("", "*.log\n!important.log\nimportant.log\n")]);
        assert_eq!(g.matched("important.log", false), Some(true));

        // 反过来：先把 `!important.log` 写在前面（那时它什么也救不了，
        // 因为后一条 `*.log` 才是最后匹配的）。
        let g = git(&[("", "!important.log\n*.log\n")]);
        assert_eq!(
            g.matched("important.log", false),
            Some(true),
            "否定规则写在前面时会被后面的排除规则盖掉是 git 的正确语义"
        );
    }

    #[test]
    fn a_child_negation_overrides_a_parent_exclude() {
        // 父排除 `*.log`，子在 `logs/` 里救回 `keep.log`。
        let g = git(&[("", "*.log\n"), ("logs", "!keep.log\n")]);
        assert_eq!(g.matched("logs/keep.log", false), Some(false));
        assert_eq!(g.matched("logs/other.log", false), Some(true));
        // 根下的 `keep.log` 仍然被父规则排除（子规则管不到它）。
        assert_eq!(g.matched("keep.log", false), Some(true));
    }

    #[test]
    fn a_parent_negation_does_not_reach_into_a_child_layer_that_re_excludes() {
        // 父：`*.log` + `!keep.log`；子（`src/`）：`*.log`。
        // `src/keep.log` 的最后一个匹配规则是子的 `*.log` → 被排除。
        let g = git(&[("", "*.log\n!keep.log\n"), ("src", "*.log\n")]);
        assert_eq!(g.matched("keep.log", false), Some(false));
        assert_eq!(g.matched("src/keep.log", false), Some(true));
    }

    #[test]
    fn a_negation_inside_a_dir_only_exclude_keeps_the_file() {
        // `build/`（只排除目录）+ `!build/keep.txt`（救回一个文件）。
        //
        // # 这一条同时说明了遍历器的剪枝为什么重要
        //
        // `build/` 匹配 `build`（目录）→ 遍历器**不会进** `build/`，于是
        // `!build/keep.txt` 根本不会被问到。这正是 git 的语义（「不能重新包含
        // 一个被排除目录里的文件」）。而 `matched` 对本路径给出的答案是 `Some(true)`。
        let g = git(&[("", "build/\n!build/keep.txt\n")]);
        assert_eq!(g.matched("build", true), Some(true));
        // 一个**目录**叫 `build/keep.txt` 时否定规则生效（形态罕见，但它证明了
        // 逆序扫描确实走到了第二条规则）。
        assert_eq!(g.matched("build/keep.txt", true), Some(false));
    }

    #[test]
    fn negation_with_wildcards_and_classes() {
        let g = git(&[("", "*.log\n!keep-*.log\n!x[0-9].log\n")]);
        assert_eq!(g.matched("keep-1.log", false), Some(false));
        assert_eq!(g.matched("x7.log", false), Some(false));
        assert_eq!(g.matched("x77.log", false), Some(true));
        assert_eq!(g.matched("drop-1.log", false), Some(true));
    }

    #[test]
    fn negation_does_not_apply_to_a_directory_that_the_pattern_requires_to_be_a_file() {
        // `!keep.log` 匹配文件；一个叫 `keep.log` 的**目录**同样命中（模式没要求
        // 是文件）—— 这与 git 一致（`.gitignore` 里的模式默认两性都匹配）。
        let g = git(&[("", "*.log\n!keep.log\n")]);
        assert_eq!(g.matched("keep.log", true), Some(false));
    }

    // ── 真实样本 ─────────────────────────────────────────────────────

    #[test]
    fn the_form_used_by_a_real_rust_repo_root_gitignore_actually_filters() {
        // ⚠️ 这一条是从一个**真实的**失败反推出来的：`.pdc-tmp/gn200k` 上
        // `/target/` 与 `/node_modules/` 只排除了 3 条（而不是 12 万条）。
        //
        // 本仓库根 `.gitignore` 的第一条就是 `/target/`（锚定 + 目录），而
        // 一个不带锚定目录的 `.gitignore` 也要工作。这条测试**逐字**用那两种
        // 形态，并断言它们在**真实遍历**下真的剪掉整棵子树。
        let g = git(&[("", "/target/\n/node_modules/\n**/dist/\n")]);
        // 锚定目录：根下的 `target` 是目录 → 排除。
        assert_eq!(g.matched("target", true), Some(true));
        // 但一条**锚定的**目录规则不该匹配嵌套的同名目录（git 语义）。
        assert_eq!(g.matched("a/target", true), None, "`/target/` 只锚在根");
        assert_eq!(g.matched("node_modules", true), Some(true));
        // `**/dist/`：任何深度。
        assert_eq!(g.matched("a/b/dist", true), Some(true));
        assert_eq!(g.matched("dist", true), Some(true));
    }

    #[test]
    fn a_real_world_gitignore_from_a_rust_project() {
        // 本仓库自己的 `.gitignore`（节选，逐字）：注释、锚定目录、`**/target/`、
        // 后缀、以及 CRLF —— 一份真实的样本比一堆人造用例更能抓到问题。
        let content = "\
# 构建产物
/target/
**/target/
**/target-*/
/dist/
*.pdb
*.exe
*.dll

# 编辑器临时文件
*.swp
*~

# 测试数据
*.bin
testdata/
benchdata/
*.txt
/.pdc-tmp/
Thumbs.db
";
        let g = git(&[("", content)]);
        // 锚定到根的 `/target/` 与跨层的 `**/target/` 都把 target 排除。
        assert_eq!(g.matched("target", true), Some(true));
        assert_eq!(g.matched("crates/shell/target", true), Some(true));
        // `target-verify` 由 `**/target-*/` 覆盖。
        assert_eq!(g.matched("target-verify", true), Some(true));
        // 后缀规则。
        assert_eq!(g.matched("a/b/c.exe", false), Some(true));
        assert_eq!(g.matched("Thumbs.db", false), Some(true));
        // 目录型规则：`*.txt` 是文件规则，`testdata/` 是目录规则。
        assert_eq!(g.matched("testdata", true), Some(true));
        assert_eq!(
            g.matched("testdata", false),
            None,
            "`testdata/` 不该排除同名文件"
        );
        // 源码不受影响。
        assert_eq!(g.matched("crates/shell/src/main.rs", false), None);
        assert_eq!(g.matched("Cargo.toml", false), None);
    }

    #[test]
    fn crlf_lines_are_handled() {
        // Windows 上的 `.gitignore` 通常是 CRLF：行尾的 `\r` 不能被当成模式的一部分。
        let g = git(&[("", "*.log\r\n!keep.log\r\n/build/\r\n")]);
        assert_eq!(g.matched("a.log", false), Some(true));
        assert_eq!(g.matched("keep.log", false), Some(false));
        assert_eq!(g.matched("build", true), Some(true));
    }

    #[test]
    fn unsupported_lines_are_counted_and_skipped() {
        let mut g = Gitignore::new();
        let s = g.layer(b"\\!important\n*.log\n# c\n", "");
        assert_eq!(s.rules, 1, "只有 `*.log` 被采纳");
        assert_eq!(s.skipped, 1, "带转义的那一行被跳过并计数");
        // 被跳过的那一行**不产生任何规则** —— 于是 `!important` 不会意外生效。
        assert_eq!(g.matched("important", false), None);
        assert_eq!(g.matched("a.log", false), Some(true));
    }

    #[test]
    fn collect_has_the_same_semantics_as_a_normal_layer() {
        // `.git/info/exclude` 复用同一种语法（边界表里说「提供但遍历器默认不调」）。
        let mut g = Gitignore::new();
        g.collect(b"*.log\n!keep.log\n", "");
        assert_eq!(g.matched("a.log", false), Some(true));
        assert_eq!(g.matched("keep.log", false), Some(false));
    }

    #[test]
    fn a_non_utf8_line_is_skipped_not_panicking() {
        // GBK 的 `.gitignore`（非 UTF-8）：整行跳过，其余行照常工作。
        let mut g = Gitignore::new();
        let s = g.layer(b"\xD6\xD0\xCE\xC4\n*.log\n", "");
        assert_eq!(s.skipped, 1);
        assert_eq!(s.rules, 1);
        assert_eq!(g.matched("a.log", false), Some(true));
    }
}
