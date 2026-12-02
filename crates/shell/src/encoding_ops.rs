//! **ROADMAP 切片 D4（§4.4）**：编码的「转换为…」与「重新解释为…」—— 纯逻辑。
//!
//! # 两件事必须分得开（这是本模块存在的理由）
//!
//! | 动作 | 改什么 | 写盘吗 | 用户的后果 |
//! |---|---|---|---|
//! | **转换**［[`Op::Convert`]］ | 文件的**字节编码** | **会**（分块转码 + 全量重写） | 文件变成另一种编码，字节全变 |
//! | **重新解释**［[`Op::Reinterpret`]］ | 只改**解码器** | **不会** | 文件一个字节都不动，只是「怎么读它」变了 |
//!
//! 这两件事在界面上长得像，后果却相反。所以本模块把「哪一种动作、能不能做、要用户
//! 确认什么」全部收进一个**纯函数状态机**，`app.rs` 只负责取事实与执行：
//!
//! ```text
//!   Facts（app 取）            begin(op, facts)            用户看到
//!   ───────────────           ────────────────            ─────────
//!   has_doc / dirty /     →   Step::{Blocked,            →  状态栏一句话 /
//!   readonly / untitled /      NoOp, Preview, Apply}        预览 + 再按一次确认
//!   binary / len / current
//! ```
//!
//! # 三条保护（验收原文：「脏文档与只读文档有保护」）
//!
//! 1. **只读文档不能转换**：转换要写盘，只读的语义就是「不写」。
//! 2. **有未保存改动的文档不能重新解释**：重新解释要**重读文件**，内存里那些编辑
//!    （它们是 UTF-8 片段，不属于任何源编码）会连同撤销栈一起丢掉。宁可拒绝，
//!    也不要静默丢改动。
//! 3. **转换必须确认**：它会**整体重写原文件**（没有原位写的可能 —— 换编码后每个
//!    字节的偏移都不成立）。确认之前只在状态栏显示预览，不碰文件。
//!
//! # 为什么转换走「保存格式 + 保存」而不是自己写一份转码
//!
//! 本项目已经有**一条**经过验收的转码写路径（`save_convert::export_converted`：
//! 分块读 → 转 → 临时文件 → `FlushFileBuffers` → `ReplaceFileW`，峰值内存与文件
//! 大小无关）。本模块只产出「目标编码是什么」，写盘复用那条路径 —— 于是
//! 「取消后目标不变」「失败不留临时文件」「代码页上限」这些性质不需要第二次证明。
//!
//! # 红法（每条测试怎么失败）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `readonly_documents_can_never_be_converted` | 删掉 `facts.readonly` 那一条 |
//! | `dirty_documents_cannot_be_reinterpreted` | 删掉 `facts.dirty` 那一条 |
//! | `convert_always_asks_first` | `begin` 直接返回 `Apply` |
//! | `same_encoding_is_a_noop_not_a_preview` | 目标等于当前仍给出预览 |
//! | `non_unicode_targets_are_refused` | 允许 `Latin-1` 作为转换目标 |
//! | `the_preview_says_which_file_and_which_encodings` | 预览文案里漏掉路径或编码 |
//! | `confirm_revalidates_the_facts` | `confirm` 不复核 `readonly` |
//! | `reinterpret_only_changes_the_decoder` | `confirm(Reinterpret)` 返回 `Convert` 的副作用 |
//! | `reinterpret_recomputes_eol_lang_and_bom` | 直接改 `encoding` 而不重算换行/语言 |

use projectdocs_text::{Encoding, FileConformance};

/// 用户选的一次编码动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 把文件**写成**另一种编码（全量重写）。
    Convert(Encoding),
    /// 只换解码器（不写盘）。
    Reinterpret(Encoding),
}

impl Op {
    /// 目标编码。
    pub fn target(self) -> Encoding {
        match self {
            Op::Convert(e) | Op::Reinterpret(e) => e,
        }
    }

    /// 会写盘吗。
    pub fn writes_disk(self) -> bool {
        matches!(self, Op::Convert(_))
    }

    /// 菜单 / 状态栏 / 命令面板里的名字。
    ///
    /// 命令面板的文字来自 `commands::meta`（同一个动词的第二份），所以生产路径
    /// 目前只在测试里读它；留着的理由与 `lineops::LineOp::label` 相同。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn label(self) -> String {
        match self {
            Op::Convert(e) => format!("转换为 {}", e.name()),
            Op::Reinterpret(e) => format!("重新解释为 {}", e.name()),
        }
    }
}

/// 一次请求面对的文档事实（纯数据，`Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Facts {
    /// 有可编辑文档。
    pub has_doc: bool,
    /// 无标题（没有真实路径）。
    pub untitled: bool,
    /// 有未保存改动。
    pub dirty: bool,
    /// 只读（`--readonly` 或工作区未解锁）。
    pub readonly: bool,
    /// 疑似二进制。
    pub binary: bool,
    /// 文档字节数。
    pub len: u64,
    /// 当前编码。
    pub current: Encoding,
    /// 转换上限（MiB，来自 `convert_limit_mb`）。
    pub limit_mb: u64,
}

/// 一次编码动作的完整计划（确认之后由 `app.rs` 执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// 动作本身。
    pub op: Op,
    /// 源编码。
    pub from: Encoding,
    /// 目标编码。
    pub to: Encoding,
    /// 目标文件路径（转换写它、重新解释读它）。
    pub path: String,
    /// 文档字节数（预览里如实报）。
    pub len: u64,
    /// 文档当时是不是脏的（转换确认文案要用）。
    pub dirty: bool,
}

/// 状态机的一步。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// 拒绝：带一句给用户看的原因（**必须可见**）。
    Blocked(&'static str),
    /// 什么都不用做（目标与现状相同）。
    NoOp(&'static str),
    /// 需要确认：`text` 是状态栏 / 对话框里的预览。
    Preview { text: String, plan: Plan },
    /// 已确认，可以执行。
    Apply(Plan),
}

/// 明确拒绝的转换目标（会丢字，或根本不是「转换」）。
fn is_unicode_superset(e: Encoding) -> bool {
    matches!(
        e,
        Encoding::Utf8 | Encoding::Utf8Bom | Encoding::Utf16Le | Encoding::Utf16Be
    )
}

/// 事实层面的通用拒绝理由（两种动作共用）。
fn common_block(facts: &Facts) -> Option<&'static str> {
    if !facts.has_doc {
        return Some("没有当前文档");
    }
    if facts.binary {
        return Some("二进制文件不能改编码");
    }
    None
}

/// 预览文案：**必须**说清「哪一个文件、从什么到什么、会不会写盘、怎么确认」。
pub fn preview_text(plan: &Plan) -> String {
    let size = format!("{:.1} KiB", plan.len as f64 / 1024.0);
    match plan.op {
        Op::Convert(to) => {
            let extra = if plan.dirty {
                "（文档有未保存改动，会按新编码一起写盘）"
            } else {
                ""
            };
            format!(
                "转换为 {}：将把 {} 整体重写为 {}（{size} 源字节）{extra}；\
                 再执行一次确认，Esc 取消",
                to.name(),
                plan.path,
                to.name()
            )
        }
        Op::Reinterpret(to) => format!(
            "重新解释为 {}：只改解码方式、**不写盘**，{}（{size}）的字节不变；\
             再执行一次确认，Esc 取消",
            to.name(),
            plan.path
        ),
    }
}

/// 请求一次编码动作：能不能做、要不要先确认。
pub fn begin(op: Op, facts: &Facts, path: &str) -> Step {
    if let Some(reason) = common_block(facts) {
        return Step::Blocked(reason);
    }
    let to = op.target();
    if to == facts.current {
        return Step::NoOp(if op.writes_disk() {
            "已经是这个编码（无需转换）"
        } else {
            "已经按这个编码解码（无需重新解释）"
        });
    }
    match op {
        Op::Convert(to) => {
            if facts.readonly {
                return Step::Blocked("只读文档：不能写盘转换（用 --edit 或 文件 > 允许编辑 解锁）");
            }
            if facts.untitled {
                return Step::Blocked("无标题文档还没有文件路径（先保存再转换）");
            }
            if !is_unicode_superset(to) {
                return Step::Blocked("只能转换成 Unicode 编码（UTF-8 / UTF-16），否则会丢字");
            }
            if facts.limit_mb > 0 && facts.len > facts.limit_mb.saturating_mul(1024 * 1024) {
                return Step::Blocked("文档超过转换上限（设置 convert_limit_mb 可调）");
            }
            let plan = Plan {
                op,
                from: facts.current,
                to,
                path: path.to_string(),
                len: facts.len,
                dirty: facts.dirty,
            };
            Step::Preview {
                text: preview_text(&plan),
                plan,
            }
        }
        Op::Reinterpret(_) => {
            if facts.dirty {
                return Step::Blocked("有未保存改动：重新解释要重读文件，会丢掉它们（先保存或撤销）");
            }
            if facts.untitled {
                return Step::Blocked("无标题文档还没有文件路径（重新解释要读文件）");
            }
            let plan = Plan {
                op,
                from: facts.current,
                to,
                path: path.to_string(),
                len: facts.len,
                dirty: false,
            };
            Step::Preview {
                text: preview_text(&plan),
                plan,
            }
        }
    }
}

/// 用户按了第二次（确认）。**重新复核一遍事实**：预览之后文档可能变脏、变只读。
pub fn confirm(plan: Plan, facts: &Facts) -> Step {
    if let Some(reason) = common_block(facts) {
        return Step::Blocked(reason);
    }
    match plan.op {
        Op::Convert(_) => {
            if facts.readonly {
                return Step::Blocked("文档已变成只读：不能写盘转换");
            }
            if facts.dirty != plan.dirty {
                // 预览之后又改了文档：让用户再看一眼（不静默按旧预览写盘）。
                let fresh = Plan { dirty: facts.dirty, ..plan };
                if facts.dirty {
                    return Step::Preview {
                        text: preview_text(&fresh),
                        plan: fresh,
                    };
                }
                return Step::Apply(fresh);
            }
            Step::Apply(plan)
        }
        Op::Reinterpret(_) => {
            if facts.dirty {
                return Step::Blocked("文档现在有未保存改动：先保存再重新解释");
            }
            Step::Apply(plan)
        }
    }
}

/// 「重新解释」之后这份文件是什么：**只换解码器**，换行 / 语言 / BOM 按新编码重算。
///
/// # 为什么必须重算而不是只改 `encoding`
///
/// 状态栏的「换行」与「语言」都是**在解码后的文本上**判出来的（`text::conformance`
/// 的模块文档记着那条教训：UTF-16 的 `\r\n` 在字节上是 `0D 00 0A 00`，直接扫字节会
/// 把 CRLF 报成 LF）。只改 `encoding` 会让状态栏显示「GB18030 · LF」，而正文按
/// GB18030 解出来的换行其实是 CRLF —— 两处各自说谎。
///
/// # 参数
///
/// `head` 是文件开头至多 1 MiB 的字节（调用方一次 `read_range` 拿到）；本函数
/// **不做 IO**，所以「重新解释读到多少」这件事仍然只有一个能审计的地方。
pub fn reinterpret_conformance(
    current: &FileConformance,
    forced: Encoding,
    path: &str,
    head: &[u8],
) -> FileConformance {
    let mut out = current.clone();
    out.encoding = forced;
    // 用户显式指定 = 100% 确定（置信度这一栏只有自动识别才有意义）。
    out.encoding_confidence = 100;
    out.bom_len = bom_len_of(forced, head);
    let body = &head[(out.bom_len as usize).min(head.len())..];
    let cap = body.len().min(64 * 1024);
    let decoded = projectdocs_text::LineDecoder::new(forced).decode_all(&body[..cap]);
    out.eol = projectdocs_text::detect_eol(decoded.as_bytes()).eol;
    let lang = projectdocs_text::detect_lang(path, decoded.as_bytes());
    out.lang = lang.lang;
    out.lang_source = lang.source;
    // 用户说它是文本，就不是二进制。
    out.nul_at = None;
    out
}

/// `forced` 的 BOM 长度 —— 只有**真的**以那段 BOM 开头才算。
fn bom_len_of(forced: Encoding, head: &[u8]) -> u32 {
    let want: &[u8] = match forced {
        Encoding::Utf8Bom => b"\xEF\xBB\xBF",
        Encoding::Utf16Le => b"\xFF\xFE",
        Encoding::Utf16Be => b"\xFE\xFF",
        _ => return 0,
    };
    if head.starts_with(want) {
        want.len() as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            has_doc: true,
            untitled: false,
            dirty: false,
            readonly: false,
            binary: false,
            len: 2048,
            current: Encoding::Utf8,
            limit_mb: 1024,
        }
    }

    #[test]
    fn readonly_documents_can_never_be_converted() {
        let f = Facts {
            readonly: true,
            ..facts()
        };
        match begin(Op::Convert(Encoding::Utf16Le), &f, "C:\\a.txt") {
            Step::Blocked(why) => assert!(why.contains("只读"), "{why}"),
            other => panic!("只读文档必须被拒绝：{other:?}"),
        }
        // 重新解释**可以**在只读文档上做：它一个字节都不写。
        assert!(matches!(
            begin(Op::Reinterpret(Encoding::Gb18030), &f, "C:\\a.txt"),
            Step::Preview { .. }
        ));
    }

    #[test]
    fn dirty_documents_cannot_be_reinterpreted() {
        let f = Facts {
            dirty: true,
            ..facts()
        };
        match begin(Op::Reinterpret(Encoding::Gb18030), &f, "C:\\a.txt") {
            Step::Blocked(why) => assert!(why.contains("未保存"), "{why}"),
            other => panic!("脏文档不能重新解释：{other:?}"),
        }
        // 转换**可以**（保存本来就允许脏文档），但预览必须说明这一点。
        match begin(Op::Convert(Encoding::Utf16Le), &f, "C:\\a.txt") {
            Step::Preview { text, .. } => assert!(text.contains("未保存改动"), "{text}"),
            other => panic!("脏文档转换应当进入预览：{other:?}"),
        }
    }

    #[test]
    fn convert_always_asks_first() {
        let step = begin(Op::Convert(Encoding::Utf16Le), &facts(), "C:\\a.txt");
        let Step::Preview { text, plan } = step else {
            panic!("第一次必须只给预览，不能直接写盘");
        };
        assert_eq!(plan.to, Encoding::Utf16Le);
        assert_eq!(plan.from, Encoding::Utf8);
        assert!(text.contains("再执行一次确认"), "{text}");
        // 确认之后才 Apply。
        assert!(matches!(confirm(plan, &facts()), Step::Apply(_)));
    }

    #[test]
    fn same_encoding_is_a_noop_not_a_preview() {
        assert!(matches!(
            begin(Op::Convert(Encoding::Utf8), &facts(), "C:\\a.txt"),
            Step::NoOp(_)
        ));
        assert!(matches!(
            begin(Op::Reinterpret(Encoding::Utf8), &facts(), "C:\\a.txt"),
            Step::NoOp(_)
        ));
    }

    #[test]
    fn non_unicode_targets_are_refused() {
        for bad in [Encoding::Gb18030, Encoding::Latin1, Encoding::Unknown] {
            match begin(Op::Convert(bad), &facts(), "C:\\a.txt") {
                Step::Blocked(why) => assert!(why.contains("Unicode"), "{why}"),
                other => panic!("{bad:?} 必须被拒绝：{other:?}"),
            }
        }
    }

    #[test]
    fn documents_without_a_path_or_over_the_limit_are_refused() {
        let untitled = Facts {
            untitled: true,
            ..facts()
        };
        assert!(matches!(
            begin(Op::Convert(Encoding::Utf16Le), &untitled, ""),
            Step::Blocked(_)
        ));
        let big = Facts {
            len: 2 * 1024 * 1024,
            limit_mb: 1,
            ..facts()
        };
        match begin(Op::Convert(Encoding::Utf16Le), &big, "C:\\a.txt") {
            Step::Blocked(why) => assert!(why.contains("上限"), "{why}"),
            other => panic!("超限必须被拒绝：{other:?}"),
        }
        let binary = Facts {
            binary: true,
            ..facts()
        };
        assert!(matches!(
            begin(Op::Reinterpret(Encoding::Latin1), &binary, "C:\\a.bin"),
            Step::Blocked(_)
        ));
        assert!(matches!(
            begin(Op::Convert(Encoding::Utf8Bom), &Facts::default(), "C:\\a.txt"),
            Step::Blocked(_)
        ));
    }

    #[test]
    fn the_preview_says_which_file_and_which_encodings() {
        let Step::Preview { text, .. } =
            begin(Op::Convert(Encoding::Utf8Bom), &facts(), "C:\\w\\a.txt")
        else {
            panic!("应当预览");
        };
        for needle in ["C:\\w\\a.txt", "UTF-8 BOM", "整体重写", "2.0 KiB"] {
            assert!(text.contains(needle), "预览缺 {needle}：{text}");
        }
        let Step::Preview { text, .. } =
            begin(Op::Reinterpret(Encoding::Gb18030), &facts(), "C:\\w\\a.txt")
        else {
            panic!("应当预览");
        };
        for needle in ["GB18030", "不写盘", "C:\\w\\a.txt"] {
            assert!(text.contains(needle), "预览缺 {needle}：{text}");
        }
    }

    #[test]
    fn confirm_revalidates_the_facts() {
        let Step::Preview { plan, .. } =
            begin(Op::Convert(Encoding::Utf16Le), &facts(), "C:\\a.txt")
        else {
            panic!("应当预览");
        };
        let became_readonly = Facts {
            readonly: true,
            ..facts()
        };
        assert!(matches!(
            confirm(plan.clone(), &became_readonly),
            Step::Blocked(_)
        ));
        // 预览之后变脏：再给一次预览（不静默按旧文案写盘）。
        let became_dirty = Facts {
            dirty: true,
            ..facts()
        };
        assert!(matches!(
            confirm(plan.clone(), &became_dirty),
            Step::Preview { .. }
        ));
        // 重新解释在确认时变脏 → 拒绝。
        let Step::Preview { plan, .. } =
            begin(Op::Reinterpret(Encoding::Latin1), &facts(), "C:\\a.txt")
        else {
            panic!("应当预览");
        };
        assert!(matches!(
            confirm(plan, &became_dirty),
            Step::Blocked(_)
        ));
    }

    #[test]
    fn reinterpret_only_changes_the_decoder() {
        let step = begin(Op::Reinterpret(Encoding::Gb18030), &facts(), "C:\\a.txt");
        let Step::Preview { plan, .. } = step else {
            panic!("应当预览");
        };
        assert!(!plan.op.writes_disk(), "重新解释不写盘");
        assert!(matches!(confirm(plan, &facts()), Step::Apply(p) if !p.op.writes_disk()));
        assert!(Op::Convert(Encoding::Utf8).writes_disk());
    }

    #[test]
    fn reinterpret_recomputes_eol_lang_and_bom() {
        // 一份 UTF-16 LE（带 BOM）的 `fn main()\r\n`，按 UTF-8 的视角是一堆乱码；
        // 重新解释为 UTF-16 LE 之后，换行必须是 CRLF、语言必须是 Rust。
        let mut wide: Vec<u8> = vec![0xFF, 0xFE];
        for ch in "fn main() {\r\n}\r\n".encode_utf16() {
            wide.extend_from_slice(&ch.to_le_bytes());
        }
        let wrong = FileConformance::empty();
        let fixed = reinterpret_conformance(&wrong, Encoding::Utf16Le, "a.rs", &wide);
        assert_eq!(fixed.encoding, Encoding::Utf16Le);
        assert_eq!(fixed.bom_len, 2, "UTF-16 LE 的 BOM 是 2 字节");
        assert_eq!(fixed.eol, projectdocs_text::Eol::Crlf, "换行要在解码后判");
        assert_eq!(fixed.lang, projectdocs_text::Lang::Rust);
        assert!(fixed.nul_at.is_none(), "显式指定之后不再当二进制");

        // 没有 BOM 时 bom_len = 0（不假装有）。
        let no_bom = &wide[2..];
        let fixed = reinterpret_conformance(&wrong, Encoding::Utf16Le, "a.rs", no_bom);
        assert_eq!(fixed.bom_len, 0);
        // 当成 UTF-8 解释同一段字节：不做 BOM 处理。
        let fixed = reinterpret_conformance(&wrong, Encoding::Utf8, "a.rs", b"abc\n");
        assert_eq!(fixed.bom_len, 0);
        assert_eq!(fixed.eol, projectdocs_text::Eol::Lf);
    }

    #[test]
    fn every_op_has_a_label_that_names_the_target() {
        for op in [
            Op::Convert(Encoding::Utf16Be),
            Op::Reinterpret(Encoding::Latin1),
        ] {
            let label = op.label();
            assert!(
                label.contains(op.target().name()),
                "{label} 里没有目标编码名"
            );
        }
    }
}
