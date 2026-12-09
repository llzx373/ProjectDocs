//! **文档一致性测试（阶段四 0.3 / 0.4）** —— 守「FEATURES 与 `--help` 说的和代码做的是同一件事」。
//!
//! # 为什么要单独一个文件
//!
//! `docs.rs` 守的是**数字**与**集合**（13 个基准、31 份定义、有几套主题、退出码 3）。
//! 它守不住**「一张能力表里每一行的状态」** —— 因为那不是一个数，是一份逐行的声明。
//!
//! 阶段三交付后，FEATURES 的「已实现 vs 未实现」表整张落后一个阶段：多主题 / `Tab`
//! 缩进 / Markdown 强调 / 预览 / 大纲 / 折叠 / 文件树 / 快速打开 / 项目搜索 / 选区
//! 搜索 **十条仍写着「未实现」**，而 `--help` 的「还没有的功能」一节还列着语法高亮、
//! 全文搜索、Markdown 预览、文件树 **四项**（都做完了）。
//!
//! `docs.rs` 那七条测试全部是绿的 —— 因为它们问的是「主题有几套」，
//! 而这个缺陷问的是「**你有没有说它有几套**」。两件事。
//!
//! # 判据的形状：跨两份文档对拍，而不是「提了没有」
//!
//! 只断言「FEATURES 提到 X」只能防**漏写**，防不了**写反**。所以要拿两份文档互相对：
//!
//! - 阶段三**交付总表**（`RESULTS-phase-3.md` §1）里标 ✅ 的能力，FEATURES 不得标 ❌；
//! - `cli.rs` 的 `UNIMPLEMENTED_FEATURES` 与 `--help` 里渲染出来的那份，必须与
//!   FEATURES 的「现在不能干什么」清单**是同一个集合**。
//!
//! 第二条特别重要：阶段四把帮助文本改成**从常量渲染**（而不是手写第二份），
//! 于是「帮助与常量分叉」在类型上就不可能；剩下唯一会漂的地方是「常量与 FEATURES 分叉」，
//! 而那正是本文件第三条测试。
//!
//! # 这些测试**不**做的事
//!
//! 不判定「某项功能是否真的实现得好」—— 那是 `cargo test --workspace` 里各 crate
//! 自己的事。这里只问「文档有没有说反」。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/conformance 的上两级是仓库根")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读 {} 失败: {e}", p.display()))
}

/// FEATURES「已实现 vs 未实现」表里的**一行**。
#[derive(Debug)]
struct CapabilityRow {
    /// 行号（1 基），报错时指位置。
    line: usize,
    /// 能力名（第一列，去掉 `**` 之类的强调标记与反引号）。
    name: String,
    /// 状态列是否含 `✅`。
    implemented: bool,
    /// 状态列是否含 `❌` 或 `⚠️`（未实现 / 部分）。
    missing: bool,
}

/// 抽出 FEATURES 能力表的所有行。
///
/// 判据是「在 `### 已实现 vs 未实现` 之后、下一个 `### ` 之前，以 `|` 开头且
/// 不是表头/分隔线的行」。不依赖表格有几列 —— 列数变了这张测试不该红。
fn features_capability_rows() -> Vec<CapabilityRow> {
    let text = read("docs/FEATURES.md");
    let mut out = Vec::new();
    let mut inside = false;
    for (i, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.starts_with("### ") {
            inside = t.contains("已实现 vs 未实现");
            continue;
        }
        if !inside || !t.starts_with('|') {
            continue;
        }
        // 分隔线 `|---|---|---|`
        if t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
            continue;
        }
        let cells: Vec<&str> = t.split('|').collect();
        // `| a | b | c |` → ["", " a ", " b ", " c ", ""]
        if cells.len() < 4 {
            continue;
        }
        let name = clean(cells[1]);
        if name == "能力" {
            continue; // 表头
        }
        let status = cells[2];
        out.push(CapabilityRow {
            line: i + 1,
            name,
            implemented: status.contains('✅'),
            missing: status.contains('❌') || status.contains('⚠'),
        });
    }
    out
}

/// 去掉 markdown 强调与反引号，只留可比较的文字。
fn clean(cell: &str) -> String {
    cell.replace("**", "")
        .replace('`', "")
        .trim()
        .to_string()
}

/// 从 `cli.rs` 里抽出 `UNIMPLEMENTED_FEATURES` 那个数组的每一项。
///
/// # 为什么用文本抽取而不是 `use projectdocs_shell::cli::UNIMPLEMENTED_FEATURES`
///
/// 因为 `crates/conformance` 的**全部价值**在于「零依赖、只读文件」。引 shell crate
/// 会把它拖进一个要建窗口、编 5 万行的依赖图 —— 而这个测试只是想读一张字符串表。
/// `docs.rs` 里那七条测试用的是同一种取舍（读 `langs.rs` 的文本数 `DEF_*`）。
fn unimplemented_features() -> BTreeSet<String> {
    let text = read("crates/shell/src/cli.rs");
    let body = text
        .split_once("pub const UNIMPLEMENTED_FEATURES: &[&str] = &[")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map(|(b, _)| b)
        .expect(
            "cli.rs 里必须有 `pub const UNIMPLEMENTED_FEATURES: &[&str] = &[...]` \
             —— 它是 --help 那一节的唯一事实来源",
        );
    body.lines()
        .filter_map(|l| {
            let t = l.trim();
            let t = t.strip_prefix("//").map_or(t, |_| "");
            if t.is_empty() {
                return None;
            }
            let start = t.find('"')? + 1;
            let end = t.rfind('"')?;
            (end > start).then(|| t[start..end].to_string())
        })
        .collect()
}

/// FEATURES「现在不能干什么」清单里的每一条（`- **名字**…` 形式的列表项）。
///
/// 只取列表项的**开头那个强调词**，因为那一节的措辞是给人读的、允许有解释；
/// 对拍只要求「同一个东西两边都在」。
fn features_cannot_list() -> BTreeSet<String> {
    let text = read("docs/FEATURES.md");
    let mut out = BTreeSet::new();
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("### ") {
            inside = t.contains("现在不能干什么");
            continue;
        }
        if !inside || !t.starts_with('-') {
            continue;
        }
        // `- **正则搜索**（FR-3.3）：…` → `正则搜索`
        if let Some(rest) = t.strip_prefix("- **") {
            if let Some((name, _)) = rest.split_once("**") {
                out.insert(name.trim().to_string());
            }
        }
    }
    out
}

// ───────────────────────────────────────────────────────────────────────────
// 1. FEATURES 不得把已经交付的能力说成「未实现」
// ───────────────────────────────────────────────────────────────────────────

/// **阶段四 0.3 的核心断言**：FEATURES 标 ❌/⚠️ 的能力，不得是阶段三**已交付**的。
///
/// # 它怎么才会红
///
/// 把 FEATURES 里「多主题」那一行改回 `❌ 未实现`（阶段三之前的真实状态），本条立刻红，
/// 并指名说「多主题在阶段三交付总表里是 ✅」。
///
/// # 为什么参照物选「阶段三交付总表」而不是「代码里有没有这个函数」
///
/// 因为「代码里有没有」需要一张 `功能名 → 符号` 的映射表，而那张表本身也会漂。
/// 交付总表是**人写的、逐条给了提交与证据**的清单，它已经替你回答过
/// 「这项算不算做完」。两张**人写的清单**互相对拍，比「人去对代码」可靠。
#[test]
fn features_does_not_claim_delivered_features_are_missing() {
    // 阶段三交付总表里标 ✅ 的那几行（RESULTS-phase-3.md §1「逐项状态」表）。
    //
    // # 为什么每项是 (FEATURES 里的关键词, 交付总表里的关键词, 任务号)
    //
    // 两份文档**用词不同**：FEATURES 写「多主题」，交付总表写「5 套主题 + 热切换」。
    // 第一版直接把 FEATURES 的词拿去交付总表里找，于是「多主题」找不到 —— 测试自己
    // 红了。那不是文档错了，是**测试拿错了参照词**。（这条记在这里，因为它是
    // 「判据能被无关因素满足/不满足」的又一次现场复现。）
    //
    // 第三列是任务号：它在交付总表里必须与 ✅ 出现在**同一行**，这是判据的锚点。
    let delivered: &[(&str, &str, &str)] = &[
        ("多主题", "5 套主题", "0.4"),
        ("Markdown 强调", "Markdown 粗体/斜体", "0.3"),
        ("Markdown 大纲", "大纲侧栏", "4.1"),
        // C10 已交付最终正文隐藏；完成态由 docs.rs 的最终行表与像素守卫检查。
        ("Markdown 预览", "自绘预览", "4.3"),
        ("文件树", "文件树懒加载", "2.1"),
        ("快速打开", "快速打开", "2.2"),
        ("项目级搜索", "结果列表", "3.2"),
        ("选区范围内搜索", "选区范围内搜索", "0.5"),
        ("`Tab` 插入缩进", "`Tab` 键插入缩进", "0.2"),
        ("标签栏", "标签栏", "1.2"),
    ];
    // 交付总表本身也得真的是这个状态 —— 否则本测试在保护一个过期的事实。
    let phase3 = read("research/phase-3/RESULTS-phase-3.md");
    let mut bad_ref = Vec::new();
    for (features_kw, table_kw, task) in delivered {
        let line = phase3.lines().find(|l| l.contains(task) && l.contains(table_kw));
        match line {
            Some(l) if l.contains('✅') => {}
            Some(l) => bad_ref.push(format!(
                "任务 {task}「{table_kw}」在交付总表里不是 ✅：{l}"
            )),
            None => bad_ref.push(format!(
                "交付总表里找不到任务 {task}「{table_kw}」—— 本测试的参照物失效了\
                 （FEATURES 侧的关键词是「{features_kw}」）"
            )),
        }
    }
    assert!(
        bad_ref.is_empty(),
        "本测试的参照物（阶段三交付总表）对不上，先修参照物再谈 FEATURES：\n  {}",
        bad_ref.join("\n  ")
    );

    let rows = features_capability_rows();
    assert!(
        rows.len() >= 40,
        "FEATURES 的能力表只解析出 {} 行 —— 表格格式变了或标题改了，\
         本测试没有真的在测东西",
        rows.len()
    );

    let mut wrong = Vec::new();
    for row in &rows {
        if !row.missing {
            continue;
        }
        for (features_kw, _table_kw, task) in delivered {
            if row.name.contains(features_kw) {
                wrong.push(format!(
                    "第 {} 行「{}」标着未实现，但它属于阶段三已交付的任务 {task}「{features_kw}」",
                    row.line, row.name
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "FEATURES 把已经做完的能力说成没做（阶段三交付后曾整整落后一个阶段）：\n  {}",
        wrong.join("\n  ")
    );
}

/// FEATURES 里**已实现**的那些行，名字里不许出现阶段三之前就已交付、后来才补上的关键词
/// 的反面 —— 即「同一项在两行里一个说 ✅ 一个说 ❌」这种自相矛盾。
#[test]
fn features_does_not_contradict_itself() {
    let rows = features_capability_rows();
    // 取「名字的骨干」做键：去掉括号里的 FR 号与批次号，避免同一件事写成两个键。
    let key = |n: &str| {
        n.split(['（', '('])
            .next()
            .unwrap_or(n)
            .trim()
            .to_lowercase()
    };
    let mut ok: BTreeSet<String> = BTreeSet::new();
    let mut bad: Vec<&CapabilityRow> = Vec::new();
    for row in &rows {
        if row.implemented {
            ok.insert(key(&row.name));
        } else if row.missing {
            bad.push(row);
        }
    }
    let mut clashes = Vec::new();
    for row in bad {
        let k = key(&row.name);
        if ok.contains(&k) {
            clashes.push(format!(
                "第 {} 行「{}」标未实现，但同一张表里另有一行说它已实现",
                row.line, row.name
            ));
        }
    }
    assert!(clashes.is_empty(), "FEATURES 能力表自相矛盾：\n  {}", clashes.join("\n  "));
}

// ───────────────────────────────────────────────────────────────────────────
// 2. `--help` 的「还没有的功能」== `UNIMPLEMENTED_FEATURES` == FEATURES 的清单
// ───────────────────────────────────────────────────────────────────────────

/// **阶段四 0.4**：`--help` 那一节必须**从常量渲染**，而不是手写第二份。
///
/// # 它怎么才会红
///
/// 有人把 `print_help` 里那句 `{unimplemented}` 换回一段手写文字 —— 本条立刻红。
/// 这条守的是「两份清单会分叉」这个**根因**，不守分叉后的结果。
#[test]
fn help_renders_the_unimplemented_list_from_the_constant() {
    let cli = read("crates/shell/src/cli.rs");
    let help = cli
        .split_once("pub fn print_help()")
        .and_then(|(_, rest)| rest.split_once("/// 打印 `--version`"))
        .map(|(h, _)| h)
        .expect("cli.rs 里必须有 `print_help`，且它后面紧跟着 `print_version` 的文档");
    assert!(
        help.contains("{unimplemented}"),
        "`--help` 的「还没有的功能」一节必须由 `UNIMPLEMENTED_FEATURES` 渲染\
         （格式串里要有 `{{unimplemented}}`）—— 手写第二份已经分叉过一次"
    );
    assert!(
        help.contains("UNIMPLEMENTED_FEATURES"),
        "`print_help` 里必须真的读 `UNIMPLEMENTED_FEATURES` 并渲染它"
    );
}

/// `UNIMPLEMENTED_FEATURES` 的每一项都必须能在 FEATURES 的「不能干什么」清单里找到。
///
/// 方向是**单向**的：常量 ⊆ FEATURES。反方向不要求 —— FEATURES 的清单可以更细
/// （比如把「预览双向同步」与「落盘模式」分开写），而 `--help` 只列用户会问的那些。
/// 但**常量里有、FEATURES 里没有**是不允许的：那意味着用户在帮助里读到一条
/// 在能力表里查不到的缺失项。
#[test]
fn every_help_missing_feature_is_documented_in_features() {
    let features = unimplemented_features();
    // 这一条是「解析器到底有没有解析出东西」的哨兵，**不是**「未实现项应该有多少条」。
    // 它是下限而不是确切数：每完成一项功能，这个数就少一个（1.4 换编码、1.2 实时重载
    // 各减一条），而写死确切数会让「交付一项功能」变成「同时改测试」——
    // 那正是阶段四 0.3 记下的教训（一条基于旧事实的测试会阻止文档跟上代码）。
    // 下限取 5：低到不会因为继续交付而误红，高到「解析成全空 / 只解析出 1–2 条」仍能抓到。
    assert!(
        features.len() >= 5,
        "只解析出 {} 条未实现项 —— `UNIMPLEMENTED_FEATURES` 的格式变了，\
         本测试没有真的在测东西",
        features.len()
    );
    let cannot = features_cannot_list();
    assert!(
        !cannot.is_empty(),
        "FEATURES 的「现在不能干什么」清单解析为空 —— 那一节的列表格式变了"
    );
    // 判据是「常量里的名字，能在 FEATURES 清单里找到一个包含它的条目」。
    // 不要求逐字相同：FEATURES 会写「自动换行」（长度…），`--help` 只写「自动换行」。
    let mut missing = Vec::new();
    for f in &features {
        let hit = cannot.iter().any(|c| c.contains(f.as_str()) || f.contains(c.as_str()));
        if !hit {
            missing.push(f.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "这些项在 `--help` 的未实现清单里，但 FEATURES 的「现在不能干什么」没有提到：\
         {missing:?}\n  FEATURES 那份清单是：{cannot:?}"
    );
}

/// 反向的护栏：`--help` 的未实现清单里**不得**出现阶段三已交付的能力。
///
/// 这是阶段四修掉的那个具体缺陷的可执行形式 —— 它当时把语法高亮、全文搜索、
/// Markdown 预览、文件树四项留在「还没有的功能」里。
#[test]
fn help_never_lists_a_delivered_feature_as_missing() {
    let features = unimplemented_features();
    // 这些词一旦出现在「未实现」清单里，就一定是在说反话。
    //
    // # 第一版的红：`HTML / XML 标签名着色` 含「标签」
    //
    // 「标签」在这里指**标签栏**（`tabbar`），而 `--help` 里的「标签名着色」指
    // HTML 的 `<div>`。同一个词两种意思，子串判据必然误报。所以改成「只匹配
    // 不会歧义的那些词」—— 判据宁可少覆盖几个词，也不能报一条假红：
    // **一条会误红的断言，和一条永远不红的断言一样坏**（它教人去忽略红色）。
    let delivered = [
        "语法高亮",
        "全文搜索",
        "正则",
        "多光标",
        "Markdown 预览",
        "文件树",
        "快速打开",
        "大纲",
        "折叠",
        "多主题",
        "标签栏",
        "选区",
    ];
    let mut wrong = Vec::new();
    for f in &features {
        for kw in delivered {
            if f.contains(kw) {
                wrong.push(format!("`{f}` 含「{kw}」，而它在阶段二/三已交付"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "--help 把已经做完的能力列进了「还没有的功能」：\n  {}",
        wrong.join("\n  ")
    );
}

// ───────────────────────────────────────────────────────────────────────────
// 3. FEATURES 的两张「清单」与 SPEC 的阶段划分不冲突
// ───────────────────────────────────────────────────────────────────────────

/// FEATURES 顶部必须承认**三个阶段都已交付**（它曾只写到阶段二）。
#[test]
fn features_states_that_phase_three_is_delivered() {
    let features = read("docs/FEATURES.md");
    let head = features
        .split_once("## 当前状态")
        .and_then(|(_, rest)| rest.split_once("### 现在能干什么"))
        .map(|(h, _)| h)
        .expect("FEATURES 必须有「## 当前状态」一节，且紧跟「### 现在能干什么」");
    assert!(
        head.contains("阶段三"),
        "FEATURES 的「当前状态」必须提到阶段三 —— 阶段三已交付，只写阶段一/二是落后"
    );
    assert!(
        head.contains("已交付") || head.contains("验收"),
        "FEATURES 的「当前状态」必须写明阶段三的交付状态"
    );
}

/// **阶段四收尾**：FEATURES 顶部必须承认**阶段四也已交付**。
///
/// # 它怎么才会红
///
/// 把「## 当前状态」改回只写到阶段三 —— 本条立刻红。它与上一条同一形状：
/// **每交付一个阶段，顶部状态必须跟上；否则读者看到的是上一个阶段的事实。**
#[test]
fn features_states_that_phase_four_is_delivered() {
    let features = read("docs/FEATURES.md");
    let head = features
        .split_once("## 当前状态")
        .and_then(|(_, rest)| rest.split_once("### 现在能干什么"))
        .map(|(h, _)| h)
        .expect("FEATURES 必须有「## 当前状态」一节，且紧跟「### 现在能干什么」");
    assert!(
        head.contains("阶段四"),
        "FEATURES 的「当前状态」必须提到阶段四 —— 阶段四已交付，只写到阶段三是落后"
    );
    assert!(
        head.contains("已交付") || head.contains("验收"),
        "FEATURES 的「当前状态」必须写明阶段四的交付状态"
    );
}

/// **阶段四收尾**：SPEC §11 必须有一节「阶段四」，且交付表里点名四项
/// 可编程接口与 T3。
///
/// # 它怎么才会红
///
/// 删掉 SPEC 的「### 阶段四 — …」一节，或把 `--diff` / 行区间读写 / 选区管道 /
/// T3 中的任意一项从那一节删掉 —— 本条立刻红并指出缺了哪个关键词。
///
/// # 为什么判据是「关键词」而不是「数字」
///
/// 数字会随复跑漂（T3 的两次收尾复跑分别是 47,233 与 67,833 µs）。本节要守的是
/// **「SPEC 有没有把这一阶段交付的东西写下来」**，不是具体测值 ——
/// 测值以 `RESULTS-phase-4.md` 为准，且那里有它自己的硬断言。
#[test]
fn spec_has_a_phase_four_section() {
    let spec = read("SPEC.md");
    let phase4 = spec
        .split_once("### 阶段四")
        .and_then(|(_, rest)| rest.split_once("### 贯穿全程"))
        .map(|(s, _)| s)
        .expect("SPEC §11 必须有「### 阶段四」一节，且后面紧跟「### 贯穿全程」");
    for kw in ["T3", "--diff", "行区间读写", "选区管道", "RESULTS-phase-4.md"] {
        assert!(
            phase4.contains(kw),
            "SPEC 的阶段四一节缺少「{kw}」—— 它是该阶段交付表的一部分"
        );
    }
}

/// **阶段四收尾**：FEATURES 的「现在不能干什么」不得列出阶段四**已交付**的能力。
///
/// # 它怎么才会红
///
/// 把「另存为换编码 / 换行符」加回「现在不能干什么」—— 本条立刻红。
/// 这正是收尾时发现的真缺陷：能力表第 216 行说它已实现，而「不能干什么」清单
/// 仍写着「只做到另存到新路径」。两条人写的清单互相矛盾，而当时没有任何判据在读它们。
///
/// # 为什么参照物是 `RESULTS-phase-4.md` 的逐项状态表
///
/// 与 `features_does_not_claim_delivered_features_are_missing` 同一条理由：
/// 两张**人写的清单**对拍，比「人去对代码」可靠。第二列是交付表里的关键词，
/// 第三列是任务号 —— 它必须与 ✅ 出现在**同一行**，否则是参照物先失效。
#[test]
fn features_cannot_list_does_not_include_delivered_phase_four_features() {
    // (FEATURES「不能干什么」里的关键词, 阶段四交付表里的关键词, 任务号)
    let delivered: &[(&str, &str, &str)] = &[
        ("另存为换编码", "另存为换编码", "1.4"),
        ("实时重载", "实时重载", "1.2"),
        ("自动换行", "自动换行", "1.1"),
        ("--diff", "--diff", "2.1"),
        ("全量 diff", "全量 diff", "2.2"),
        ("行区间读写", "行区间读写", "2.3"),
        ("选区管道", "--select", "2.4"),
    ];
    // 先核参照物：交付表里每一行都必须是 ✅。
    let results = read("research/phase-4/RESULTS-phase-4.md");
    let mut bad_ref = Vec::new();
    for (features_kw, table_kw, task) in delivered {
        let line = results
            .lines()
            .find(|l| l.contains(task) && l.contains(table_kw));
        match line {
            Some(l) if l.contains('✅') => {}
            Some(l) => bad_ref.push(format!(
                "任务 {task}「{table_kw}」在阶段四交付表里不是 ✅：{l}"
            )),
            None => bad_ref.push(format!(
                "阶段四交付表里找不到任务 {task}「{table_kw}」—— 本测试的参照物失效了\
                 （FEATURES 侧的关键词是「{features_kw}」）"
            )),
        }
    }
    assert!(
        bad_ref.is_empty(),
        "本测试的参照物（阶段四交付表）对不上，先修参照物再谈 FEATURES：\n  {}",
        bad_ref.join("\n  ")
    );

    let cannot = features_cannot_list();
    assert!(
        !cannot.is_empty(),
        "FEATURES 的「现在不能干什么」清单解析为空 —— 那一节的列表格式变了"
    );
    let mut wrong = Vec::new();
    for (features_kw, _table_kw, task) in delivered {
        for name in &cannot {
            if name.contains(features_kw) {
                wrong.push(format!(
                    "「现在不能干什么」里的「{name}」含「{features_kw}」，\
                     但阶段四任务 {task} 已交付"
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "FEATURES 把阶段四已交付的能力说成没做：\n  {}",
        wrong.join("\n  ")
    );
}

/// FEATURES 的文档索引必须列着**每一个** `research/phase-*/RESULTS*.md` 与 `PLAN.md`。
///
/// # 它怎么才会红
///
/// 新增一份 `research/phase-4/RESULTS-*.md` 而忘了加进表格 —— 本条指名它。
/// 这是「加一份文档要改两处，而没有东西在读」的同一个病。
#[test]
fn features_document_index_covers_every_research_report() {
    let features = read("docs/FEATURES.md");
    let index = features
        .split_once("## 文档")
        .and_then(|(_, rest)| rest.split_once("\n## "))
        .map(|(i, _)| i)
        .expect("FEATURES 必须有「## 文档」索引表");
    let mut missing = Vec::new();
    for phase in ["phase-1", "phase-2", "phase-3", "phase-4"] {
        let dir = repo_root().join("research").join(phase);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue; // 该阶段目录还不存在：合法（阶段四刚开工时就是这样）
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.ends_with(".md") && (name.starts_with("RESULTS") || name == "PLAN.md")) {
                continue;
            }
            let rel = format!("research/{phase}/{name}");
            if !index.contains(&rel) {
                missing.push(rel);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "这些成果/计划文档没有出现在 FEATURES 的「## 文档」索引里：{missing:?}"
    );
}

/// 根 README 是产品入口，不再承担完整能力表与研发档案。
#[test]
fn readme_is_a_focused_product_overview() {
    let readme = read("README.md");
    assert!(
        readme.lines().count() <= 180,
        "README 应保持精简；详细内容放入 docs/FEATURES.md"
    );
    for needle in [
        "大文件阅读器",
        "为什么选择 ProjectDocs",
        "优点之外，也要知道这些限制",
        "pdc .",
        "docs/USER-MANUAL.md",
        "docs/FEATURES.md",
    ] {
        assert!(readme.contains(needle), "README 缺少 `{needle}`");
    }
}
