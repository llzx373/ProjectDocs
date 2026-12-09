//! **文档一致性测试**（P9）—— 把「文档里的数字」钉在「代码里的事实」上。
//!
//! # 为什么要这些测试
//!
//! 阶段二写出来的一批数字是**手抄**的：FEATURES 说「13 个基准」、SPEC 的 §13 表里
//! 列了 13 行、`run.ps1` 的 `$all` 数组里 13 个名字、`benches/Cargo.toml` 里 13 个
//! `[[bin]]`。四份东西描述同一个集合，而**没有任何东西在读它们**。任何一次「加一个
//! 基准」只要漏改其中一处，文档就静默地开始说谎 —— 而且这种谎话的最坏形态是
//! 「测试全绿、文档说支持」。
//!
//! 前几个 P 的报告里反复出现同一类事（§8.8 第 4/5 条、§9.8 第 4 条：测试断言了
//! 共享可变状态；§10.4 的两处手算错）。这个是同一个病根在**文档**上的版本：
//! 断言落在「我以为」而不是「可执行的形式」上。所以修法也一样 —— 改成一个跑得起来
//! 的判据。
//!
//! # 这些测试**不**做的事
//!
//! 它们不测性能、不跑基准、不读 `benchdata/`（那目录不进仓库，CI 上不存在）。
//! 只做「静态事实」的核对：某个名字集合在两个地方是否相同、某个计数的文档说法与
//! 代码常量是否一致。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 仓库根。集成测试的 `CARGO_MANIFEST_DIR` 是 `crates/conformance`，上两级是根。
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

/// 从 `benches/Cargo.toml` 里取出全部 `[[bin]] name = "..."`。
///
/// 这是「一个 bin 一行 JSON」的**唯一**口径来源 —— 下面的测试都拿它当参照。
fn bench_bins() -> BTreeSet<String> {
    let text = read("benches/Cargo.toml");
    let mut out = BTreeSet::new();
    let mut waiting_for_name = false;
    for line in text.lines() {
        let t = line.trim();
        if t == "[[bin]]" {
            waiting_for_name = true;
            continue;
        }
        if waiting_for_name {
            if let Some(rest) = t.strip_prefix("name") {
                if let Some(v) = rest.split('"').nth(1) {
                    out.insert(v.to_string());
                    waiting_for_name = false;
                }
            } else if !t.is_empty() && !t.starts_with('#') {
                // 允许 `path = ...` 等字段出现在 name 之前/之后，这里只等 name。
            }
        }
    }
    out
}

/// 从 `run.ps1` 里取出 `$all = @('gen', 'open', ...)` 那个数组。
fn run_ps1_all() -> BTreeSet<String> {
    let text = read("run.ps1");
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("$all = @("))
        .expect("run.ps1 里必须有 `$all = @(...)` 这个基准全集");
    let inner = line
        .split_once("@(")
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(inner, _)| inner)
        .expect("`$all = @(` 之后的括号必须闭合");
    inner
        .split(',')
        .map(|s| s.trim().trim_matches('\'').trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

// ───────────────────────────────────────────────────────────────────────────
// 1. 基准集合：四份描述必须是同一个集合
// ───────────────────────────────────────────────────────────────────────────

/// `benches/Cargo.toml` 的 `[[bin]]` 与 `run.ps1` 的 `$all` 必须**完全相同**。
///
/// 这是最重要的一条：少一个 `[[bin]]` → 脚本找不到 exe；少一个 `$all` 条目 →
/// 那个基准永远不会在 `-Bench` 里跑（P9 之前 `bw`/`tb2`/`tier` 就是这样漏掉的）。
#[test]
fn run_ps1_runs_exactly_the_bins_that_exist() {
    let bins = bench_bins();
    let ran = run_ps1_all();
    let missing_from_script: Vec<_> = bins.difference(&ran).cloned().collect();
    let missing_from_manifest: Vec<_> = ran.difference(&bins).cloned().collect();
    assert!(
        missing_from_script.is_empty() && missing_from_manifest.is_empty(),
        "基准集合不一致：\n  benches/Cargo.toml 有而 run.ps1 不跑: {missing_from_script:?}\n  \
         run.ps1 跑而 benches/Cargo.toml 没有: {missing_from_manifest:?}"
    );
}

/// `run.ps1` 里每个基准都必须有一句「它回答什么问题」（`$questions` 表）。
///
/// SPEC §13 的首句就是「每个只回答一个问题」。表格里漏一行不会让脚本坏掉，
/// 但会让人在看输出时猜这个 bin 在测什么 —— 那正是 §13 想避免的。
#[test]
fn every_bench_has_a_published_question() {
    let ran = run_ps1_all();
    let text = read("run.ps1");
    // `$questions = @{ ... }` 到下一个顶层 `}` 为止。
    let table = text
        .split_once("$questions = @{")
        .and_then(|(_, rest)| rest.split_once("\n    }"))
        .map(|(t, _)| t)
        .expect("run.ps1 里必须有 `$questions = @{ ... }` 表");
    let mut documented = BTreeSet::new();
    for line in table.lines() {
        let t = line.trim();
        if t.starts_with('#') || t.is_empty() {
            continue;
        }
        if let Some((k, _)) = t.split_once('=') {
            documented.insert(k.trim().trim_matches('\'').trim_matches('"').to_string());
        }
    }
    let missing: Vec<_> = ran.difference(&documented).cloned().collect();
    assert!(
        missing.is_empty(),
        "这些基准在 $all 里但 $questions 表里没有对应的问题：{missing:?}"
    );
}

/// `-Bench` 跑完的 `benchdata/results/<stamp>.json` 必须是 **13 行、每行一个 JSON、
/// `probe` 字段恰好覆盖全部基准**。
///
/// 这一条读的是**最近一次真实运行**的产物（`benchdata/` 不进仓库，所以没有该目录时
/// 自动跳过 —— CI 上不该因为「没跑过基准」而红）。它测的是「一把跑完」这句话是否成立：
/// 只要 `run.ps1` 里某个 bin 静默失败、或者某一行输出不是 JSON，这里就会看到行数对不上。
#[test]
fn the_latest_bench_report_covers_every_bin() {
    let dir = repo_root().join("benchdata/results");
    if !dir.is_dir() {
        eprintln!("跳过：{} 不存在（没跑过 -Bench 的机器上不判这一条）", dir.display());
        return;
    }
    let newest = std::fs::read_dir(&dir)
        .expect("列 benchdata/results")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path());
    let Some(path) = newest else {
        eprintln!("跳过：{} 里还没有结果文件", dir.display());
        return;
    };
    let text = std::fs::read_to_string(&path).expect("读最新结果文件");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let expected = bench_bins();
    // **一个 bin 可以合法地吐多行**：`open` 跑两个尺寸、`save` 跑四档、
    // `highlight` 跑四档 + 两个文件、`search` 跑五种模式、`tier` 跑三个输入。
    // 所以判据不是「行数 == bin 数」，而是两条：
    //   ① 每个 bin 至少有一行（下面用 `uncovered` 断言）；
    //   ② 行数 ≥ bin 数（一把跑完至少每 bin 一行）。
    // 第一版把判据写成 `lines.len() == expected.len()`，于是 30 行的正常结果被判红
    // ——**错误的断言比没有断言更糟**，它会把一次成功的复跑说成失败。
    assert!(
        lines.len() >= expected.len(),
        "{} 里只有 {} 行，比 benches/Cargo.toml 的 {} 个 bin 还少 —— \
         有些基准根本没跑",
        path.display(),
        lines.len(),
        expected.len()
    );
    let mut seen = BTreeSet::new();
    for (i, line) in lines.iter().enumerate() {
        assert!(
            line.trim_start().starts_with(r#"{"probe":""#),
            "第 {} 行不是以 {{\"probe\":\" 开头的 JSON：{}",
            i + 1,
            line
        );
        let probe = line
            .trim_start()
            .split_once(r#"{"probe":""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(name, _)| name.to_string())
            .expect("probe 字段");
        // `probe` 字段与 bin 名**不总是相同**：`scroll --jump-end` 报的是
        // `scroll_jump_end`（同一个 bin 的第二种测量）。所以判据是「它属于某个 bin」，
        // 用前缀匹配：`scroll_jump_end`.starts_with(`scroll`) ✅。
        // 一个 `probe` 名若谁也不属于，说明有基准在写一个没人认识的名字 ——
        // 那正是「结果文件按 probe 分派」会静默丢掉它的情形。
        assert!(
            expected.iter().any(|b| probe.starts_with(b.as_str())),
            "第 {} 行的 probe `{probe}` 不对应 benches/Cargo.toml 里的任何 bin：{expected:?}",
            i + 1
        );
        seen.insert(probe);
    }
    // 同一个 bin 可以合法地产出多行（`open` 跑两个尺寸、`save` 跑四档），
    // 所以这里只能断言「覆盖」，不能断言「相等」。
    let uncovered: Vec<_> = expected.difference(&seen).cloned().collect();
    assert!(uncovered.is_empty(), "结果文件里缺这些基准的输出：{uncovered:?}");
}

// ───────────────────────────────────────────────────────────────────────────
// 2. 文档里那些「数得出来」的数字
// ───────────────────────────────────────────────────────────────────────────

/// `langs.rs` 的真实定义表数量 == `DISTINCT_LANGUAGES` == FEATURES/SPEC 里说的数。
///
/// 口径：`static DEF_*` 共 **32** 个，其中 `DEF_PLAIN` 是**哨兵**（没有定义的语言
/// 一律落到它，`is_noop()` 为真），不算「一份定义」。真实定义 = **31** 份，
/// 与 `pub const DISTINCT_LANGUAGES: usize = 31` 同值。
///
/// 这条测试是 P9 的诚实性抽查里唯一**当场抓到的不一致**：代码里是 31，
/// 而 FEATURES / SPEC / CHANGELOG / RESULTS 四份文档一律写「26 份」——
/// 抄的是更早期的数。修法：文档改成 31，这条测试从此把两个数焊在一起。
#[test]
fn the_definition_count_matches_what_the_docs_claim() {
    let text = read("crates/highlight/src/langs.rs");
    // 形如 `static DEF_RUST: Definition = lang! {`：
    // 取 `DEF_` 与第一个 `:` 之间的名字。**注意**这个 `:` 在 `: Definition` 里，
    // 第一版忘了截它，于是名字成了 `PLAIN: Definition`，`== "PLAIN"` 永远为假
    // —— 哨兵检查直接误报「哨兵不见了」。
    let all: Vec<String> = text
        .lines()
        .filter_map(|l| {
            let t = l.trim_start();
            let rest = t
                .strip_prefix("pub static ")
                .or_else(|| t.strip_prefix("static "))?;
            let name = rest.strip_prefix("DEF_")?;
            Some(name.split(':').next().unwrap_or("").trim().to_string())
        })
        .collect();
    assert!(
        all.iter().any(|n| n == "PLAIN"),
        "`DEF_PLAIN` 哨兵必须还在（没有定义的语言落到它）"
    );
    let real = all.iter().filter(|n| n.as_str() != "PLAIN").count();

    // 代码里的两个「同一个数」必须一致：表数 == DISTINCT_LANGUAGES。
    let distinct_line = text
        .lines()
        .find(|l| l.contains("pub const DISTINCT_LANGUAGES"))
        .expect("langs.rs 里必须有 `pub const DISTINCT_LANGUAGES`");
    let distinct: usize = distinct_line
        .rsplit('=')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(';')
        .parse()
        .unwrap_or_else(|_| panic!("DISTINCT_LANGUAGES 不是一个数：{distinct_line}"));
    assert_eq!(
        real, distinct,
        "langs.rs 有 {real} 份真实定义，但 DISTINCT_LANGUAGES 写 {distinct} —— \
         两个数必须相等（它会被 --json 输出给机器读）"
    );

    // 文档那一侧也要写着同一个数。
    for doc in ["docs/FEATURES.md", "research/phase-2/RESULTS.md", "CHANGELOG.md"] {
        let d = read(doc);
        assert!(
            d.contains(&format!("{real} 份")) || d.contains(&format!("{real} 种")),
            "{doc} 里应当写明「{real} 份定义 / {real} 种语言」这个口径（代码里就是 {real}）"
        );
    }
}

/// 主题**恰好 5 套**（FR-4.4 前半句）—— 代码里的表长与文档的说法必须同一个数。
///
/// # 这条测试的前身，以及它为什么会红
///
/// P9 写它时是 `the_single_theme_shortfall_is_admitted_everywhere`：它断言「FEATURES /
/// SPEC / RESULTS 三份文档都必须写明主题**只有 1 套**」，并断言 `theme.rs` 里恰好
/// 一个 `pub const DARK`。
///
/// **阶段三批次 0.4 把 5 套交付了**，于是这条测试开始红 —— 而它红得**对**：
/// 它守的那条事实变了。此时的正确动作是**改判据**（把「必须承认只有 1 套」换成
/// 「必须写清有几套，且与代码同数」），而**不是**把 FEATURES 改回「只有 1 套」。
///
/// > 这正是阶段四 §1.3 那个缺陷的另一半：一条**基于旧事实**的测试会主动阻止
/// > 文档跟上代码。判据要绑在**代码**上，不要绑在「当时的文档措辞」上。
///
/// # 现在的判据（两段）
///
/// 1. 代码侧：`Colours::ALL` 的长度 == 5（`[Colours; 5]` 让长度进类型，
///    改长度会编译失败；这里再对一遍文档说的数）；
/// 2. 文档侧：FEATURES 与 SPEC 都必须写出「5 套」这个数。
#[test]
fn the_five_themes_are_admitted_everywhere() {
    // ── 代码侧 ────────────────────────────────────────────────────────────
    let theme = read("crates/highlight/src/theme.rs");
    let all_line = theme
        .lines()
        .find(|l| l.contains("pub const ALL: [Colours;"))
        .expect("theme.rs 里必须有 `pub const ALL: [Colours; N]`");
    let declared: usize = all_line
        .split_once("[Colours;")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(n, _)| n.trim())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("从 `{all_line}` 里读不出表长"));
    // `ALL` 里的元素个数也必须等于声明长度。
    //
    // # 第一版这里错了：`Colours::` 只在**声明那一行**里数
    //
    // `pub const ALL: [Colours; 5] = [` 这一行里 `Colours::` 出现 **0** 次
    // （元素在接下来的 5 行里），于是断言「声明 5 与列出 0 不一致」当场红。
    // 判据本身没错（它确实要抓「声明与内容不符」），错的是**取数范围**：
    // 要从 `= [` 之后数到与之配平的 `]`。这一条留在这里，因为它是「判据对、
    // 取数范围错」的典型，而那种错会以「测试红了但代码是好的」的形式浪费一轮。
    let listed = {
        let start = all_line
            .find("= [")
            .map(|i| i + 3)
            .unwrap_or_else(|| panic!("`{all_line}` 里没有 `= [`"));
        let mut depth = 1i32;
        let mut count = 0usize;
        for (i, c) in all_line[start..].char_indices() {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        count += all_line[start..start + i].matches("Colours::").count();
                        break;
                    }
                }
                _ => {}
            }
        }
        // 元素可能跨行（本仓库目前写成一行一元素），所以把 `ALL` 定义之后
        // 直到 `];` 的整段都纳入计数。
        if count == 0 {
            let after = theme
                .split_once("pub const ALL: [Colours;")
                .and_then(|(_, rest)| rest.split_once("];"))
                .map(|(body, _)| body)
                .expect("`ALL` 的定义必须有闭合的 `];`");
            after.matches("Colours::").count()
        } else {
            count
        }
    };
    assert_eq!(
        declared, listed,
        "`ALL` 声明长度 {declared} 与列出的元素 {listed} 不一致"
    );

    // ── 文档侧 ────────────────────────────────────────────────────────────
    let want = format!("{declared} 套");
    for doc in ["docs/FEATURES.md", "SPEC.md"] {
        let d = read(doc);
        assert!(
            d.contains(&want),
            "{doc} 必须写明「{want}」（FR-4.4 前半句；代码里 `Colours::ALL` 就是 {declared} 套）"
        );
    }
}

/// **阶段五批次 3**：软换行 × 折叠的合成必须有代码、FEATURES 与 SPEC 三处证据。
#[test]
fn wrap_and_fold_composition_is_documented_as_implemented() {
    let visual = read("crates/shell/src/visual.rs");
    assert!(
        visual.contains("pub fn compose_visible_rows"),
        "visual.rs 里必须有 `compose_visible_rows`"
    );
    let app = read("crates/shell/src/app.rs");
    assert!(
        app.contains("hit_folded_wrap"),
        "app.rs 里必须有折叠 + 软换行的命中分派"
    );
    assert!(
        app.contains("Page::Visual(rows)"),
        "`caret_page_now` 必须能把合成表包成 Page::Visual"
    );
    assert!(
        app.contains("translate_scroll_composed") && app.contains("composed_follow_target"),
        "滚动与 refollow 必须读同一张合成表"
    );
    let scroll = read("crates/shell/src/scroll.rs");
    assert!(
        scroll.contains("ToPosition"),
        "滚动层必须有「行 + 段」的落点请求"
    );

    let features = read("docs/FEATURES.md");
    assert!(
        !features.contains("两张映射表尚未合成"),
        "FEATURES 不能再把软换行 × 折叠写成「尚未合成」"
    );
    assert!(
        features.contains("compose_visible_rows") && features.contains("滚轮与 Page 步长"),
        "FEATURES 应当写明合成函数与已接线的滚动路径"
    );

    let spec = read("SPEC.md");
    assert!(
        spec.contains("软换行 × 折叠合成") && spec.contains("滚动 / refollow 合成"),
        "SPEC 阶段五表必须有光标/命中与滚动/跟随两条记录"
    );
}

/// **阶段五批次 5**：自绘 UI 的像素验收必须真的有「画进 DIB、再读像素」的测试，
/// 而且 FEATURES / SPEC 不能再把它写成「只到数据层」。
#[test]
fn custom_ui_pixels_are_drawn_into_a_dib_and_asserted() {
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    assert!(
        pixels.contains("CreateDIBSection") && pixels.contains("draw_frame"),
        "像素测试必须真的把 draw_frame 画进 DIB"
    );
    for name in [
        "tab_bar_pixels_show",
        "tree_panel_pixels_show",
        "quick_panel_pixels_show",
        "results_panel_pixels_show",
        "outline_panel_pixels_show",
        "preview_panel_pixels_show",
        "carets_paint_exact",
        "status_bar_pixels_show",
        "every_theme_paints",
    ] {
        assert!(
            pixels.contains(name),
            "像素验收缺少 {name} 这一组组件"
        );
    }

    let view = read("crates/shell/src/view.rs");
    assert!(
        view.contains("gutter_top") && view.contains("body_visible"),
        "像素测试抓到的「行号槽盖住 chrome」必须有修复点"
    );

    let features = read("docs/FEATURES.md");
    assert!(
        features.contains("阶段五批次 5") && features.contains("CreateDIBSection"),
        "FEATURES 必须写明像素验收的做法"
    );
    assert!(
        !features.contains("只到 `PDC_DEBUG_*` 的数据层"),
        "FEATURES 不能再把自绘 UI 的验收写成只到数据层"
    );

    let spec = read("SPEC.md");
    assert!(
        spec.contains("自绘 UI 像素验收") && spec.contains("CreateDIBSection"),
        "SPEC 阶段五表必须有像素验收这一行"
    );
}

/// FR-2.3 多光标**已实现**：代码、FEATURES、SPEC 三处对拍。
#[test]
fn multi_cursor_is_documented_as_implemented() {
    let editor = read("crates/shell/src/editor.rs");
    assert!(
        editor.contains("pub extras: Vec<Caret>"),
        "Editor 必须有额外的光标集 `pub extras: Vec<Caret>`"
    );
    assert!(
        editor.contains("pub fn normalize_cursors"),
        "Editor 必须有 `normalize_cursors`（排序 / 去重 / 合并重叠选区）"
    );

    let features = read("docs/FEATURES.md");
    let line = features
        .lines()
        .find(|l| {
            l.starts_with('|') && l.contains("多光标") && l.contains("FR-2.3")
        })
        .expect("FEATURES 能力表里必须有一行多光标（FR-2.3）");
    assert!(
        line.contains("已实现"),
        "FEATURES 的多光标行必须标「已实现」：{line}"
    );
    assert!(
        !line.contains("❌"),
        "FEATURES 的多光标行不能再标 ❌：{line}"
    );

    let spec = read("SPEC.md");
    let row = spec
        .lines()
        .find(|l| l.starts_with("| FR-2.3"))
        .expect("SPEC §2.2 必须有 FR-2.3 一行");
    assert!(
        row.contains("已实现"),
        "SPEC 的 FR-2.3 行必须写明已实现：{row}"
    );
}

/// FR-3.3 正则搜索**已实现**：引擎、`Pattern` 开关、FEATURES 与 SPEC 必须说同一件事。
#[test]
fn regex_search_is_documented_as_implemented() {
    // 代码侧：零依赖引擎 + `Pattern` 的正则分支 + 语法错误位置。
    let regex = read("crates/core/src/regex.rs");
    assert!(
        regex.contains("pub struct Regex"),
        "crates/core/src/regex.rs 里应当有 `pub struct Regex`"
    );
    let search = read("crates/core/src/search.rs");
    assert!(
        search.contains("RegexSyntax"),
        "search.rs 里应当有 `PatternError::RegexSyntax`（显示语法错误位置）"
    );
    assert!(
        search.contains("pub regex: bool"),
        "`SearchOptions` 必须有 `regex` 开关"
    );

    // FEATURES 的能力表：不再标未实现。
    let features = read("docs/FEATURES.md");
    let line = features
        .lines()
        .find(|l| l.contains("正则搜索") && l.starts_with('|'))
        .expect("FEATURES 能力表里必须有一行正则搜索");
    assert!(
        line.contains("已实现"),
        "FEATURES 的正则能力行必须标「已实现」：{line}"
    );
    assert!(
        !line.contains("❌"),
        "FEATURES 的正则能力行不能再标 ❌：{line}"
    );

    // SPEC §2.3 的 FR-3.3 行：验收列要写「已实现」。
    let spec = read("SPEC.md");
    let row = spec
        .lines()
        .find(|l| l.starts_with("| FR-3.3"))
        .expect("SPEC §2.3 必须有 FR-3.3 一行");
    assert!(
        row.contains("已实现"),
        "SPEC 的 FR-3.3 行必须写明已实现：{row}"
    );
}

/// `--diff` **已实现**，退出码 3 保留为「未实现」的历史编号。
///
/// 阶段四 2.1 之前这条测试守的是「`--diff` 必须明确报未实现、退出 3」。
/// 现在它守的是**相反的事实**：FEATURES 的能力表不能再把 `--diff` 标成 ❌，
/// `cli.rs` 的常量仍然在（编号不漂移），但 `main.rs` 不再拿它当 `--diff` 的出口。
#[test]
fn diff_is_documented_as_implemented_and_exit_three_is_reserved() {
    let features = read("docs/FEATURES.md");
    // 取**能力表**里的那一行，而不是「第一条含 `--diff` 的表格行」：
    // 阶段四收尾新增的「阶段四实测」表也含 `--diff`，而它本来就不该写「已实现」。
    // 这是批次 0 记过的同一类取数错误（判据对、范围错）。
    let line = features
        .lines()
        .find(|l| l.contains("--diff") && l.contains("差异对比") && l.starts_with('|'))
        .expect("FEATURES 能力表里必须有一行 --diff（名字含「差异对比」）");
    assert!(
        line.contains("已实现"),
        "FEATURES 的 --diff 能力行必须标「已实现」：{line}"
    );
    assert!(
        !line.contains("❌"),
        "FEATURES 的 --diff 能力行不能再标 ❌：{line}"
    );
    let cli = read("crates/shell/src/cli.rs");
    assert!(
        cli.contains("EXIT_UNSUPPORTED: u8 = 3"),
        "cli.rs 里保留 `EXIT_UNSUPPORTED: u8 = 3`（编号 3 不换含义）"
    );
    let main = read("crates/shell/src/main.rs");
    assert!(
        !main.contains("diff_unimplemented_json") && !main.contains("report_diff_unimplemented"),
        "main.rs 里不能还有「--diff 未实现」的出口"
    );
}

/// 当前只读工作区需求必须能追溯到独立提交与真实行为验收。
#[test]
fn reader_requirements_have_commit_and_behaviour_acceptance() {
    let plan = read("research/AI-WORKSPACE-READER-PLAN.md");
    let spec = read("SPEC.md");
    let features = read("docs/FEATURES.md");
    assert!(spec.contains("AI-WORKSPACE-READER-PLAN.md"));
    assert!(spec.contains("RD-01") && spec.contains("RD-11"));
    assert!(features.contains("AI-WORKSPACE-READER-PLAN.md"));

    for n in 1..=11 {
        let id = format!("RD-{n:02}");
        let rows = plan
            .lines()
            .filter(|line| line.starts_with(&format!("| {id} |")))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1, "{id} 必须在需求追踪表中恰好出现一次");
        let row = rows[0];
        assert!(row.contains("| C"), "{id} 缺少交付提交：{row}");
        let acceptance = row.split('|').nth(4).map(str::trim).unwrap_or_default();
        assert!(acceptance.chars().count() >= 12, "{id} 缺少行为验收：{row}");
    }
}

/// C10 的完成态必须有需求、实现与真实像素三层证据。
#[test]
fn folding_is_marked_complete_with_final_rows_and_pixel_evidence() {
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("Markdown 按标题折叠"))
        .expect("FEATURES 必须有 Markdown 折叠能力行");
    assert!(row.contains("已实现") && row.contains("C10"), "{row}");
    assert!(row.contains("RenderedRow") && row.contains("像素"), "{row}");

    let spec = read("SPEC.md");
    let row = spec
        .lines()
        .find(|line| line.starts_with("| FR-5.3"))
        .expect("SPEC 必须有 FR-5.3");
    assert!(row.contains("已实现") && row.contains("C10"), "{row}");
    assert!(row.contains("RenderedRow") && row.contains("像素"), "{row}");

    let view = read("crates/text/src/view.rs");
    assert!(view.contains("pub fn load_visible_window"));
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    assert!(pixels.contains("folded_markdown_pixels_match_a_frame_without_the_hidden_body"));
}

/// C12 的本地图片只能使用明确选定的纯 Rust PNG/JPEG 解码器。
#[test]
fn local_images_keep_their_bounded_pure_rust_decoder() {
    let manifest = read("Cargo.toml");
    let dependency = manifest
        .lines()
        .find(|line| line.contains("image ="))
        .expect("workspace 必须固定 image 依赖");
    assert!(dependency.contains("=0.25.6"), "{dependency}");
    assert!(dependency.contains("default-features = false"), "{dependency}");
    assert!(dependency.contains("png") && dependency.contains("jpeg"), "{dependency}");
    let worker = read("crates/shell/src/image_preview.rs");
    assert!(worker.contains("MAX_CACHE_BYTES") && worker.contains("MAX_PIXELS"));
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    assert!(pixels.contains("preview_image_draws_real_rgba_pixels_with_alpha_compositing"));
    assert!(pixels.contains("failed_preview_image_has_visible_error_text"));
}

/// C13 不得退回只检查活动标签，或覆盖后台脏文档。
#[test]
fn external_updates_cover_background_buffers_and_save_exclusion() {
    let app = read("crates/shell/src/app.rs");
    assert!(app.contains("reload_cursor") && app.contains("reload_document_at"));
    for test in [
        "background_reload_updates_clean_files_but_never_overwrites_dirty_files",
        "active_reload_preserves_caret_selection_and_scroll_across_change_kinds",
        "saving_a_buffer_blocks_its_external_reload",
    ] {
        assert!(app.contains(test), "缺少外部更新行为测试：{test}");
    }
    let documents = read("crates/shell/src/documents.rs");
    assert!(documents.contains("pub(crate) external: crate::reload::ExternalState"));
}

/// **ROADMAP 切片 E2（§4.5）**：命名会话必须同时有纯逻辑模块、应用层接线、
/// 导入/导出与文档证据。
///
/// # 这条测试怎么红（它先于实现写出来）
///
/// 在 HEAD（b4b1a4f）上运行时 `named_session.rs` 不存在，`read()` 直接 fail ——
/// 这是「命名会话还没实现」的可执行形式。实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 命名会话是独立的纯逻辑模块 | `crates/shell/src/named_session.rs` |
/// | 上界（数量 / 名字长度 / 文件大小 / 标签数） | `MAX_SESSIONS`、`MAX_NAME_CHARS`、`session::MAX_BYTES`、`session::MAX_TABS` |
/// | 重名必须显式覆盖 | `overwrite` |
/// | 导入 / 导出共用同一份文本格式 | `import` / `export` / `write_export` |
/// | 两处同源入口 | `Command::SaveNamedSession` / `Command::OpenNamedSession` 同时在菜单与命令面板 |
/// | 文件落在 sessions 下 | `sessions` + `named` |
/// | 验收测试名 | 纯逻辑与 app 层各一组 |
#[test]
fn named_sessions_are_documented_with_save_load_import_export_and_limits() {
    let module = read("crates/shell/src/named_session.rs");
    for needle in [
        "pub const MAX_SESSIONS",
        "pub const MAX_NAME_CHARS",
        "pub fn validate_name",
        "pub fn list",
        "pub fn save",
        "pub fn load",
        "pub fn import",
        "pub fn write_export",
        "pub fn message",
        "overwrite",
    ] {
        assert!(module.contains(needle), "named_session.rs 缺少 `{needle}`");
    }
    assert!(
        module.contains("sessions") && module.contains("named"),
        "命名会话必须落在 %LOCALAPPDATA%\\ProjectDocs\\sessions\\named\\"
    );

    let commands = read("crates/shell/src/commands.rs");
    for needle in [
        "SaveNamedSession",
        "OpenNamedSession",
        "ExportNamedSession",
        "ImportNamedSession",
    ] {
        assert!(commands.contains(needle), "命令表缺少 `{needle}`");
    }

    let menu = read("crates/shell/src/menu.rs");
    assert!(menu.contains("Command::SaveNamedSession") && menu.contains("Command::OpenNamedSession"));

    let app = read("crates/shell/src/app.rs");
    for test in [
        "named_sessions_save_then_load_restore_order_positions_folds_and_flags",
        "named_session_failures_are_visible_and_leave_the_window_unchanged",
        "loading_a_named_session_in_a_read_only_window_leaves_every_tab_clean",
        "named_sessions_and_automatic_sessions_do_not_overwrite_each_other",
    ] {
        assert!(app.contains(test), "缺少命名会话应用层测试：{test}");
    }
    assert!(
        app.contains("fn save_named_session")
            && app.contains("fn load_named_session")
            && app.contains("fn apply_session_to_window"),
        "app.rs 必须把保存 / 加载 / 会话应用三件事分开接线"
    );

    let tests = read("crates/shell/src/named_session/tests.rs");
    for test in [
        "save_then_list_then_load_round_trips_the_whole_session",
        "unsafe_names_are_rejected_with_visible_reasons",
        "duplicate_names_need_an_explicit_overwrite",
        "missing_corrupt_oversized_and_rootless_sessions_have_distinct_reasons",
        "export_is_byte_identical_and_imports_back",
        "a_corrupt_import_never_touches_an_existing_session_or_the_workspace_store",
        "the_file_count_and_tab_count_caps_are_visible",
    ] {
        assert!(tests.contains(test), "缺少命名会话纯逻辑测试：{test}");
    }

    // 文档：FEATURES 能力表 + USER-MANUAL 会话章节 + ROADMAP E2 状态 + CHANGELOG。
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("命名会话"))
        .expect("FEATURES 能力表必须有一行命名会话（E2）");
    for needle in ["已实现", "E2", "导入", "导出", "50"] {
        assert!(row.contains(needle), "FEATURES 命名会话行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    assert!(
        manual.contains("命名会话") && manual.contains("导入") && manual.contains("导出"),
        "USER-MANUAL 必须写清命名会话的保存 / 加载 / 导入 / 导出"
    );
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("E2 已交付") || roadmap.contains("E2 命名会话已交付"),
        "ROADMAP §4.5 必须记录 E2 的状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("命名会话") && changelog.contains("E2"),
        "CHANGELOG 必须记录 E2 命名会话"
    );
}

/// **ROADMAP 切片 E1（§4.5）**：多根工作区必须同时有模型、树 / 清单 / 搜索 / 会话
/// 的根集合、应用层入口与文档证据。
///
/// # 这条测试怎么红（它先于实现写出来）
///
/// 在 HEAD（`bcb84e4`）上运行时 `workspace.rs` 里没有 `pub struct Root` /
/// `add_root`，ROADMAP 写的是「E1 未实现」，FEATURES 没有「多根文件树」行 ——
/// 三处任一都会让这条测试红（前两处是 `assert!`，文档处是找不到行）。
/// 实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 多根模型与硬上界 | `Workspace::add_root` / `from_saved_roots` / `same_roots` / `contains`、`MAX_ROOTS` |
/// | 树持有多个根且可零读恢复 | `Tree::with_roots` / `add_root_unopened` / `reload_root` / `toggle_root_at` |
/// | 快速打开合并清单 | `Catalog::with_roots` / `is_multi_root` / `entry_root` / `roots_overlap` |
/// | 结果按根归属 | `List::start_roots` / `root_of_file` / `display_file` / `publish_at` |
/// | 会话保存根列表 | `Session.roots` / `root_list` / `session::MAX_ROOTS` |
/// | 应用层入口 | `Command::AddWorkspaceRoot` / `CycleProjectScope`、`add_workspace_root` / `apply_session_roots` / `cycle_results_scope` |
/// | 验收测试名 | 模型 / 树 / 快速打开 / 结果 / 会话 / 应用各一组 |
#[test]
fn multi_root_workspaces_are_documented_with_roots_merge_and_scope() {
    let workspace = read("crates/shell/src/workspace.rs");
    for needle in [
        "pub const MAX_ROOTS",
        "pub struct Root",
        "pub fn add_root",
        "pub fn from_saved_roots",
        "pub fn same_roots",
        "pub fn contains",
        "pub fn root_for",
    ] {
        assert!(workspace.contains(needle), "workspace.rs 缺少 `{needle}`");
    }
    assert!(
        workspace.contains("fn same_roots") || workspace.contains("pub fn same_roots"),
        "workspace 必须能比较两份根列表"
    );

    let filetree = read("crates/shell/src/filetree.rs");
    for needle in [
        "pub fn with_roots",
        "pub fn add_root_unopened",
        "pub fn reload_root",
        "pub fn toggle_root_at",
        "pub fn root_count",
        "pub fn root_path",
    ] {
        assert!(filetree.contains(needle), "filetree.rs 缺少 `{needle}`");
    }

    let quickopen = read("crates/shell/src/quickopen.rs");
    for needle in [
        "pub fn with_roots",
        "pub fn is_multi_root",
        "pub fn entry_root",
        "fn roots_overlap",
        "fn absolute_key",
    ] {
        assert!(quickopen.contains(needle), "quickopen.rs 缺少 `{needle}`");
    }

    let results = read("crates/shell/src/results.rs");
    for needle in [
        "pub fn start_roots",
        "pub fn is_multi_root",
        "pub fn root_of_file",
        "fn display_file",
        "pub fn publish_at",
        "fn root_labels",
    ] {
        assert!(results.contains(needle), "results.rs 缺少 `{needle}`");
    }

    let session = read("crates/shell/src/session.rs");
    for needle in ["pub roots:", "pub fn root_list", "pub const MAX_ROOTS"] {
        assert!(session.contains(needle), "session.rs 缺少 `{needle}`");
    }

    let commands = read("crates/shell/src/commands.rs");
    for needle in ["AddWorkspaceRoot", "CycleProjectScope"] {
        assert!(commands.contains(needle), "命令表缺少 `{needle}`");
    }

    let app = read("crates/shell/src/app.rs");
    for needle in [
        "fn add_workspace_root",
        "fn apply_session_roots",
        "fn cycle_results_scope",
        "fn search_roots_for",
        "ScrollOp::ProjectCycleScope",
        "tree_watch: Vec<crate::tree_watch::TreeWatch>",
    ] {
        assert!(app.contains(needle), "app.rs 缺少 `{needle}`");
    }
    for test in [
        "adding_a_second_root_keeps_the_primary_and_merges_the_navigation_indexes",
        "project_search_scope_can_be_one_root_or_all_roots",
        "a_multi_root_workspace_saves_and_restores_its_root_list",
    ] {
        assert!(app.contains(test), "缺少多根应用层测试：{test}");
    }
    for test in [
        "two_roots_are_independent_rows_and_expansions",
        "reloading_one_root_leaves_the_other_root_and_its_error_state_alone",
    ] {
        assert!(filetree.contains(test), "缺少多根树测试：{test}");
    }
    for test in [
        "merging_two_roots_keeps_every_file_with_its_own_root",
        "a_merged_catalog_shares_one_entry_budget_across_roots",
    ] {
        assert!(quickopen.contains(test), "缺少多根快速打开测试：{test}");
    }
    for test in [
        "hits_from_two_roots_keep_their_own_paths_and_row_prefixes",
        "a_scan_covers_every_root_and_attributes_each_hit",
    ] {
        assert!(results.contains(test), "缺少多根搜索结果测试：{test}");
    }
    let session_tests = read("crates/shell/src/session/tests.rs");
    for test in [
        "a_multi_root_session_round_trips_the_root_list",
        "an_old_single_root_session_has_no_root_lines_and_reads_as_one_root",
    ] {
        assert!(
            session_tests.contains(test),
            "缺少多根会话测试：{test}"
        );
    }

    // 文档：FEATURES 能力表 + USER-MANUAL 导航章节 + ROADMAP E1 状态 + CHANGELOG。
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("多根文件树"))
        .expect("FEATURES 能力表必须有一行多根文件树（E1）");
    for needle in ["已实现", "E1", "独立", "范围"] {
        assert!(row.contains(needle), "FEATURES 多根行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    assert!(
        manual.contains("多根") && manual.contains("Ctrl+Shift+E"),
        "USER-MANUAL 必须写清多根与项目搜索范围切换"
    );
    assert!(
        manual.contains("一次只作用于一个根"),
        "USER-MANUAL 必须写清跨文件替换的单根边界"
    );
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("E1 多根文件树与 E2 命名会话已交付"),
        "ROADMAP §4.5 必须记录 E1 的状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("多根文件树") && changelog.contains("切片 E1"),
        "CHANGELOG 必须记录 E1 多根文件树"
    );
}

/// **ROADMAP 切片 E3（§4.5）**：双视图 + 同步滚动必须同时有纯逻辑模块、两块共用
/// 一套绘制、应用层接线与文档证据。
///
/// # 这条测试怎么红（它先于实现写出来）
///
/// 在 HEAD（896d7b2）上运行时 `split.rs` 不存在，`read()` 直接 fail ——
/// 这是「双视图还没实现」的可执行形式。实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 几何 / 归属 / 拖动 / 同步是独立的纯逻辑模块 | `crates/shell/src/split.rs` |
/// | 两块共用一套绘制（一个视图窗口） | `view::Frame::body_window` + `divider` |
/// | 应用层接线（开 / 关 / 换焦点 / 同步） | `split_enable` / `split_disable` / `focus_pane` / `split_sync_scroll` |
/// | 单视图逐字节等价的前提 | `split: None`（启动时） |
/// | 验收测试名 | 纯逻辑 + app 层 + 像素各一组 |
/// | FEATURES 能力行 / USER-MANUAL 章节 / ROADMAP E3 状态 / CHANGELOG | 四份文档 |
#[test]
fn dual_view_and_sync_scroll_are_documented_with_geometry_ownership_and_sync() {
    let module = read("crates/shell/src/split.rs");
    for needle in [
        "pub fn allocate",
        "pub fn clamp_ratio",
        "pub fn ratio_for_pointer",
        "pub struct Panes",
        "pub struct TabDrag",
        "pub fn sync_vertical",
        "pub fn sync_horizontal",
        "pub fn plan",
    ] {
        assert!(module.contains(needle), "split.rs 缺少 `{needle}`");
    }
    let view = read("crates/shell/src/view.rs");
    for needle in ["pub body_window", "pub divider", "pub pane:", "fn draw_frame"] {
        assert!(view.contains(needle), "view.rs 缺少 `{needle}`");
    }
    let app = read("crates/shell/src/app.rs");
    for f in [
        "fn split_enable",
        "fn split_disable",
        "fn focus_pane",
        "fn split_sync_scroll",
        "fn rebuild_other_pane",
        "fn transfer_tab_to_pane",
        "fn divider_drag_move",
    ] {
        assert!(app.contains(f), "app.rs 缺少 `{f}`");
    }
    for test in [
        "enabling_the_split_moves_the_active_tab_to_b",
        "a_single_tab_is_cloned_instead_of_moved",
        "focus_moves_the_active_document_not_just_the_flag",
        "closing_the_last_tab_of_a_pane_collapses_the_split",
        "sync_writes_only_the_inactive_pane",
        "sync_off_leaves_the_follower_alone",
        "dropping_a_tab_on_the_other_pane_moves_it",
        "cancelling_a_drag_leaves_every_tab_where_it_was",
    ] {
        assert!(app.contains(test), "缺少双视图应用层测试：{test}");
    }
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    assert!(
        pixels.contains("split_panes_paint_two_bodies_two_tab_strips_and_one_divider"),
        "像素断言必须覆盖两块正文 / 两条标签栏 / 分界线"
    );
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("双视图 + 同步滚动"))
        .expect("FEATURES 能力表必须有一行双视图（E3）");
    for needle in ["E3", "同步滚动", "Ctrl+\\", "F6"] {
        assert!(row.contains(needle), "FEATURES 双视图行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    assert!(
        manual.contains("双视图与同步滚动") && manual.contains("Ctrl+Alt+S"),
        "USER-MANUAL 必须写清双视图与同步滚动的键位"
    );
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("E3 双视图 + 同步滚动也已交付"),
        "ROADMAP §4.5 必须记录 E3 的状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("双视图 + 同步滚动") && changelog.contains("切片 E3"),
        "CHANGELOG 必须记录 E3 双视图"
    );
}

/// **ROADMAP 切片 F2（§4.6）**：缩放 / 全屏 / 专注模式必须同时有纯逻辑、接线、
/// 像素断言与四份文档证据。
///
/// # 这条测试怎么红
///
/// 在 F2 之前运行时 `zoom.rs` / `viewmode.rs` 不存在，`read()` 直接 fail。
/// 实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 档位 / 取整 / 夹紧 / 提示是纯逻辑 | `zoom.rs` 的 `LEVELS` / `zoom_metrics` / `status_text` |
/// | 模式 / 可见性 / Esc / 几何是纯逻辑 | `viewmode.rs` 的 `chrome_rows` / `escape_target` / `enter_fullscreen` |
/// | 全屏要的四个平台调用 | `window_placement` / `monitor_bounds` / `apply_borderless_fullscreen` / `restore_window_placement` |
/// | 应用层接线 | `zoom_step` / `apply_zoom_level` / `persist_zoom_metrics` / `set_fullscreen` / `set_focus_mode` / `apply_font_live` |
/// | 字号立即生效 | 设置页测试 `font_metrics_are_live_ints_in_pixels` |
/// | 像素验收 | 80%/200% 三条 + 两种模式两条 |
/// | FEATURES / USER-MANUAL / ROADMAP / CHANGELOG | 四份文档 |
#[test]
fn zoom_fullscreen_and_focus_are_documented_with_geometry_and_persistence() {
    let zoom = read("crates/shell/src/zoom.rs");
    for needle in [
        "pub const LEVELS",
        "pub const MIN_PERCENT",
        "pub const MAX_PERCENT",
        "pub fn level_for_percent",
        "pub fn zoom_metrics",
        "pub fn limit_reason",
        "pub fn status_text",
        "pub fn set_level",
        "pub fn current_metrics",
    ] {
        assert!(zoom.contains(needle), "zoom.rs 缺少 `{needle}`");
    }
    let viewmode = read("crates/shell/src/viewmode.rs");
    for needle in [
        "pub fn chrome_rows",
        "pub fn status_bar_visible",
        "pub fn tab_strip_visible",
        "pub fn left_sidebars_visible",
        "pub fn escape_target",
        "pub fn enter_fullscreen",
        "pub fn exit_fullscreen",
        "pub fn borderless_style",
        "pub fn menu_available",
    ] {
        assert!(viewmode.contains(needle), "viewmode.rs 缺少 `{needle}`");
    }
    let platform = read("crates/platform/src/win32.rs");
    for needle in [
        "pub fn window_placement",
        "pub fn monitor_bounds",
        "pub fn apply_borderless_fullscreen",
        "pub fn restore_window_placement",
    ] {
        assert!(platform.contains(needle), "win32.rs 缺少 `{needle}`");
    }
    let app = read("crates/shell/src/app.rs");
    for f in [
        "fn zoom_step",
        "fn zoom_reset",
        "fn apply_zoom_level",
        "fn persist_zoom_metrics",
        "fn apply_font_live",
        "fn set_fullscreen",
        "fn set_focus_mode",
        "fn refresh_view_mode",
    ] {
        assert!(app.contains(f), "app.rs 缺少 `{f}`");
    }
    for test in [
        "zoom_step_persists_once_and_updates_the_font_metrics",
        "a_failed_zoom_write_keeps_the_font_and_says_so",
        "out_of_range_zoom_levels_stop_with_a_visible_reason",
        "zoom_and_settings_share_the_same_font_source",
        "focus_mode_hides_the_status_bar_without_touching_the_setting",
        "fullscreen_without_a_window_fails_cleanly_and_says_so",
    ] {
        assert!(app.contains(test), "缺少缩放 / 全屏 / 专注应用层测试：{test}");
    }
    let settings = read("crates/shell/src/settings_page/tests.rs");
    assert!(
        settings.contains("font_metrics_are_live_ints_in_pixels"),
        "设置页必须断言 font.size / font.line_height 立即生效"
    );
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    for test in [
        "zoomed_frames_scale_glyphs_row_height_and_the_gutter",
        "zoomed_frames_keep_preview_and_minimap_geometry_consistent",
    ] {
        assert!(pixels.contains(test), "缺少缩放像素断言：{test}");
    }
    let chrome_pixels = read("crates/shell/src/view/chrome_pixel_tests.rs");
    for test in [
        "focus_mode_chrome_is_only_the_title_row_and_no_status_bar",
        "fullscreen_chrome_drops_the_menu_and_toolbar_but_keeps_the_status_bar",
    ] {
        assert!(chrome_pixels.contains(test), "缺少模式像素断言：{test}");
    }
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("缩放 / 全屏 / 专注模式"))
        .expect("FEATURES 能力表必须有一行缩放 / 全屏 / 专注模式（F2）");
    for needle in ["F2", "Ctrl+滚轮", "F11", "Ctrl+Shift+F11", "80%", "立即生效"] {
        assert!(row.contains(needle), "FEATURES 缩放行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    for needle in [
        "缩放、全屏与专注模式",
        "先专注、后全屏",
        "Ctrl+0",
        "已是上限",
        "font.size` | 整数 8–32 | `15` | 立即",
    ] {
        assert!(manual.contains(needle), "USER-MANUAL 缺少 `{needle}`");
    }
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("F2 视图舒适度**：✅"),
        "ROADMAP §4.6 必须记录 F2 的状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("缩放 / 全屏 / 专注模式") && changelog.contains("切片 F2"),
        "CHANGELOG 必须记录 F2 缩放 / 全屏 / 专注模式"
    );
}

/// **ROADMAP 切片 F3（§4.6）**：VS Code `tokenColors` 主题导入 / 当前主题导出。
///
/// # 这条测试怎么红
///
/// 在 F3 之前运行时 `crates/shell/src/theme_import.rs` 不存在，`read()` 直接 fail
/// —— 这是「主题导入还没实现」的可执行形式。实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 格式是 VS Code `tokenColors`，`tmTheme` 明确不支持 | `theme_import.rs` 的模块文档 + `NoTokenColors` 消息 |
/// | 三条硬上界 | `MAX_BYTES` / `MAX_TOKEN_COLORS` / `MAX_SCOPE_CHARS` |
/// | 解析 / 映射 / 回退 / 导出是纯逻辑 | `parse` / `load` / `export` / `write` |
/// | 忽略 scope 与对比度修复可报告 | `ignored_scopes` / `repaired_colours` |
/// | 菜单与命令面板同源 | `Command::ImportTheme` / `Command::ExportTheme` |
/// | 导入临时生效、失败不改、导出可再导入 | app 层五个测试 + 纯逻辑七个测试 |
/// | 真像素 | `imported_theme_changes_comment_keyword_string_and_body_pixels` |
/// | 四份文档 + SPEC | FEATURES / USER-MANUAL / ROADMAP / CHANGELOG / SPEC |
#[test]
fn theme_import_supports_vscode_token_colors_with_export_and_limits() {
    let module = read("crates/shell/src/theme_import.rs");
    for needle in [
        "pub const MAX_BYTES: u64 = 256 * 1024",
        "pub const MAX_TOKEN_COLORS: usize = 2000",
        "pub const MAX_SCOPE_CHARS: usize = 200",
        "pub fn parse",
        "pub fn load",
        "pub fn export",
        "pub fn write",
        "ignored_scopes",
        "repaired_colours",
        "tmTheme",
    ] {
        assert!(
            module.contains(needle),
            "theme_import.rs 缺少 `{needle}`"
        );
    }

    let commands = read("crates/shell/src/commands.rs");
    for needle in ["ImportTheme", "ExportTheme"] {
        assert!(
            commands.contains(needle),
            "命令表缺少 `{needle}`（菜单 / 命令面板必须同源）"
        );
    }
    let menu = read("crates/shell/src/menu.rs");
    assert!(
        menu.contains("Command::ImportTheme") && menu.contains("Command::ExportTheme"),
        "菜单必须同时有导入 / 导出主题项"
    );

    let app = read("crates/shell/src/app.rs");
    for needle in [
        "fn import_theme_from",
        "fn import_theme_dialog",
        "fn export_theme_to",
        "fn export_theme_dialog",
        "custom_theme_name",
        "a_restart_drops_the_imported_theme_because_it_is_not_persisted",
    ] {
        assert!(app.contains(needle), "app.rs 缺少 `{needle}`");
    }
    for test in [
        "import_applies_immediately_and_reports_counts_in_the_status_bar",
        "a_failed_import_keeps_the_current_theme_and_says_why",
        "a_restart_drops_the_imported_theme_because_it_is_not_persisted",
        "switching_theme_drops_the_imported_overlay",
        "export_writes_a_reimportable_theme_and_reports_failures",
    ] {
        assert!(app.contains(test), "缺少主题导入 app 层测试：{test}");
    }

    let pure = read("crates/shell/src/theme_import/tests.rs");
    for test in [
        "importing_vscode_token_colors_maps_scopes_and_reports_ignored_ones",
        "missing_colors_fall_back_to_the_current_theme",
        "failed_imports_have_distinct_visible_reasons",
        "the_three_limits_are_enforced_before_any_mapping",
        "export_round_trips_to_the_same_theme",
        "unsupported_token_backgrounds_and_font_styles_are_reported",
        "unreadable_colors_are_repaired_to_the_current_theme",
    ] {
        assert!(pure.contains(test), "缺少主题导入纯逻辑测试：{test}");
    }
    let pixels = read("crates/shell/src/view/pixel_tests.rs");
    assert!(
        pixels.contains("imported_theme_changes_comment_keyword_string_and_body_pixels"),
        "缺少导入主题的语义色像素断言"
    );

    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("主题导入"))
        .expect("FEATURES 能力表必须有一行主题导入（F3）");
    for needle in ["已实现", "F3", "tokenColors", "导出", "256"] {
        assert!(row.contains(needle), "FEATURES 主题导入行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    for needle in [
        "导入主题…",
        "导出当前主题…",
        "tmTheme",
        "临时生效",
        "256",
    ] {
        assert!(manual.contains(needle), "USER-MANUAL 缺少 `{needle}`");
    }
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("F3 主题导入**：✅"),
        "ROADMAP §4.6 必须记录 F3 的已交付状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("主题导入") && changelog.contains("切片 F3"),
        "CHANGELOG 必须记录切片 F3 主题导入"
    );
    let spec = read("SPEC.md");
    assert!(
        spec.contains("tokenColors") && spec.contains("F3"),
        "SPEC 的 FR-4.4 必须写明 F3 的 VS Code tokenColors 支持"
    );
}

/// **ROADMAP 切片 F4（§4.6）**：打印 / PDF / 文件摘要。
///
/// # 这条测试怎么红
///
/// 在 F4 之前运行时 `crates/shell/src/print.rs` / `summary.rs` 不存在，`read()`
/// 直接 fail —— 这是「打印与摘要还没实现」的可执行形式。实现之后它核对：
///
/// | 事实 | 代码 / 文档 |
/// |---|---|
/// | 分页是纯逻辑、三条上界 | `print.rs` 的 `plan` / `geometry` / `MAX_PAGES` / `LINE_BYTE_CAP` / `UNINDEXED_MAX_LINES` |
/// | 摘要只读前 1 MiB、CJK 按字计词 | `summary.rs` 的 `SCAN_LIMIT` / `collect` / `count_text` |
/// | GDI 薄层与平台层 | `view::draw_print_page` / `print_metrics` 与 `print_dialog` / `PrintJob` |
/// | 打印不改文档、入口同源 | app 测试 + `Command::Print` / `DocumentSummary` |
/// | 真像素（页眉 / 正文 / 页脚 / 分页线） | `view/print_pixel_tests.rs` |
/// | 五份文档 + SPEC | FEATURES / USER-MANUAL / ROADMAP / CHANGELOG / SPEC |
#[test]
fn print_and_summary_are_documented_with_pagination_and_limits() {
    let print = read("crates/shell/src/print.rs");
    for needle in [
        "pub const MAX_PAGES",
        "pub const LINE_BYTE_CAP",
        "pub const UNINDEXED_MAX_LINES",
        "pub fn geometry",
        "pub fn plan",
        "pub fn resolve_range",
        "pub fn page_content",
        "pub fn fit_line",
        "pub fn status_text",
        "pub enum Outcome",
    ] {
        assert!(print.contains(needle), "print.rs 缺少 `{needle}`");
    }
    let summary = read("crates/shell/src/summary.rs");
    for needle in [
        "pub const SCAN_LIMIT",
        "pub fn collect",
        "pub fn count_text",
        "is_cjk_word_char",
    ] {
        assert!(summary.contains(needle), "summary.rs 缺少 `{needle}`");
    }
    let view = read("crates/shell/src/view.rs");
    for needle in ["pub fn draw_print_page", "pub fn print_metrics"] {
        assert!(view.contains(needle), "view.rs 缺少 `{needle}`");
    }
    let platform = read("crates/platform/src/win32.rs");
    for needle in [
        "pub fn print_dialog",
        "pub struct PrintJob",
        "pub enum PrintChoice",
        "StartDocW",
        "AbortDoc",
    ] {
        assert!(platform.contains(needle), "platform win32.rs 缺少 `{needle}`");
    }
    let app = read("crates/shell/src/app.rs");
    for needle in [
        "fn print_document",
        "fn document_summary",
        "fn print_settings_from",
        "fn render_page_content",
        "ScrollOp::Print",
        "ScrollOp::DocumentSummary",
    ] {
        assert!(app.contains(needle), "app.rs 缺少 `{needle}`");
    }
    for test in [
        "summary_matches_the_document_counts_and_leaves_it_clean",
        "summary_is_bounded_to_one_mebibyte_and_says_truncated",
        "printing_a_page_does_not_touch_the_document",
        "print_settings_map_every_key_from_the_settings_file",
        "print_and_summary_keys_do_not_steal_quick_open",
        "the_status_bar_byte_segment_opens_the_summary",
    ] {
        assert!(app.contains(test), "缺少打印 / 摘要 app 层测试：{test}");
    }
    let commands = read("crates/shell/src/commands.rs");
    for needle in ["Command::Print", "Command::DocumentSummary", "Ctrl+Alt+P", "Ctrl+Alt+I"] {
        assert!(commands.contains(needle), "命令表缺少 `{needle}`");
    }
    let menu = read("crates/shell/src/menu.rs");
    assert!(
        menu.contains("Command::Print"),
        "文件菜单必须有打印项（切片 F4）"
    );
    let pixels = read("crates/shell/src/view/print_pixel_tests.rs");
    for test in [
        "a_page_has_header_body_footer_and_two_rules",
        "margins_stay_blank_even_with_a_very_long_line",
        "page_two_prints_the_lines_page_one_left_out",
        "line_numbers_only_touch_the_gutter",
        "an_empty_document_prints_rules_but_no_body_ink",
    ] {
        assert!(pixels.contains(test), "缺少打印像素断言：{test}");
    }

    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("打印 / PDF / 文件摘要"))
        .expect("FEATURES 能力表必须有一行打印 / PDF / 文件摘要（F4）");
    for needle in [
        "已实现",
        "F4",
        "Ctrl+Alt+P",
        "Ctrl+Alt+I",
        "Microsoft Print to PDF",
        "500",
        "1 MiB",
    ] {
        assert!(row.contains(needle), "FEATURES 打印 / 摘要行缺少 `{needle}`：{row}");
    }
    let keys = features
        .lines()
        .find(|line| line.contains("`Ctrl+Alt+P`") && line.starts_with('|'))
        .expect("FEATURES 键位表必须有 Ctrl+Alt+P");
    assert!(keys.contains("打印"), "FEATURES 键位表的 Ctrl+Alt+P 必须写明是打印：{keys}");
    let manual = read("docs/USER-MANUAL.md");
    for needle in [
        "打印、PDF 与文件摘要",
        "Microsoft Print to PDF",
        "Ctrl+Alt+P",
        "Ctrl+Alt+I",
        "已截断",
        "没有独立摘要面板",
    ] {
        assert!(manual.contains(needle), "USER-MANUAL 缺少 `{needle}`");
    }
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("F4 打印/PDF/文件摘要**：✅"),
        "ROADMAP §4.6 必须记录 F4 的已交付状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("打印 / PDF / 文件摘要") && changelog.contains("切片 F4"),
        "CHANGELOG 必须记录切片 F4 打印 / 文件摘要"
    );
    let spec = read("SPEC.md");
    assert!(
        spec.contains("FR-4.7") && spec.contains("Microsoft Print to PDF"),
        "SPEC 必须有一条 F4 的打印 / 摘要需求（FR-4.7）"
    );
}

// ───────────────────────────────────────────────────────────────────────────
// 11. 切片 G：Web 预览（wry / WebView2）
// ───────────────────────────────────────────────────────────────────────────

/// **ROADMAP 切片 G**：Web 预览的代码、测试、文档三处必须同时存在。
///
/// 这一条挡的是「代码做了、文档没写」与「文档说支持、代码没有」两种漂移。
/// 它不测 WebView 本身（那要真实桌面），只核对**可静态验证**的事实：
///
/// | 层 | 核对的点 |
/// |---|---|
/// | 纯逻辑 | `webpreview` 六个子模块的关键入口（HTML / 协议 / 策略 / 运行时 / IPC / 事件） |
/// | 宿主 | `webview_host` 的创建 / 协议 / 导航 / IPC / 销毁 |
/// | 接线 | `app.rs` 的引擎决策、双向同步、外链确认、启动断言 |
/// | 文档 | FEATURES / USER-MANUAL / SPEC / ROADMAP / CHANGELOG / SETTINGS-PLAN |
#[test]
fn web_preview_is_documented_with_security_and_fallback() {
    // ── 纯逻辑层 ────────────────────────────────────────────────────────
    let html = read("crates/shell/src/webpreview/html.rs");
    for needle in [
        "pub fn render_markdown",
        "pub fn render_body",
        "pub fn document",
        "data-source-line",
        "Event::Html(html) => out.push_str(&escape(&html))",
    ] {
        assert!(html.contains(needle), "webpreview/html.rs 缺少 `{needle}`");
    }
    let url = read("crates/shell/src/webpreview/url.rs");
    for needle in [
        "pub fn resolve",
        "pub fn request_path",
        "pub fn page_url",
        "pub fn is_within_roots",
        "has_parent_component",
    ] {
        assert!(url.contains(needle), "webpreview/url.rs 缺少 `{needle}`");
    }
    let policy = read("crates/shell/src/webpreview/policy.rs");
    for needle in [
        "pub fn decide",
        "pub enum Engine",
        "pub const CSP",
        "script-src 'none'",
        "img-src http://pdc.file",
        "pub fn nav_decision",
        "MAX_WEB_BYTES",
        "MAX_WEB_LINES",
    ] {
        assert!(policy.contains(needle), "webpreview/policy.rs 缺少 `{needle}`");
    }
    let runtime = read("crates/shell/src/webpreview/runtime.rs");
    for needle in ["pub fn classify", "pub fn probe", "EdgeUpdate", "is_placeholder"] {
        assert!(runtime.contains(needle), "webpreview/runtime.rs 缺少 `{needle}`");
    }
    let ipc = read("crates/shell/src/webpreview/ipc.rs");
    for needle in [
        "pub const INIT_SCRIPT",
        "pub fn parse",
        "pub struct SyncGuard",
        "pdc:scroll:",
    ] {
        assert!(ipc.contains(needle), "webpreview/ipc.rs 缺少 `{needle}`");
    }
    let events = read("crates/shell/src/webpreview/events.rs");
    for needle in ["pub fn post", "pub fn take_all", "pub fn note_created", "pub fn note_destroyed"] {
        assert!(events.contains(needle), "webpreview/events.rs 缺少 `{needle}`");
    }

    // ── 宿主层 ──────────────────────────────────────────────────────────
    let host = read("crates/shell/src/webview_host.rs");
    for needle in [
        "with_custom_protocol",
        "with_ipc_handler",
        "with_navigation_handler",
        "with_new_window_req_handler",
        "with_permission_handler",
        "with_download_started_handler",
        "Content-Security-Policy",
        "impl Drop for WebPreview",
    ] {
        assert!(host.contains(needle), "webview_host.rs 缺少 `{needle}`");
    }

    // ── 接线与测试 ──────────────────────────────────────────────────────
    let app = read("crates/shell/src/app.rs");
    for needle in [
        "fn open_preview",
        "fn poll_webview",
        "fn refresh_webview",
        "fn webview_to_source",
        "fn confirm_external_link",
        "fn reopen_preview_if_open",
        "crate::webview_host::WebPreview::create",
        "crate::webpreview::policy::decide",
    ] {
        assert!(app.contains(needle), "app.rs 缺少 `{needle}`");
    }
    let main = read("crates/shell/src/main.rs");
    assert!(
        main.contains("the_startup_path_never_creates_a_webview"),
        "缺少启动零 WebView 的断言"
    );
    let schema = read("crates/shell/src/settings_schema.rs");
    for key in ["preview.engine", "preview.web_max_mb", "preview.web_max_lines"] {
        assert!(schema.contains(key), "settings_schema 缺少 `{key}`");
    }

    // ── 文档 ────────────────────────────────────────────────────────────
    let features = read("docs/FEATURES.md");
    let row = features
        .lines()
        .find(|line| line.starts_with('|') && line.contains("Markdown / HTML 预览"))
        .expect("FEATURES 能力表必须有一行 Markdown / HTML 预览（切片 G）");
    for needle in ["WebView2", "pdc://", "preview.engine", "8 MiB", "降级", "CSP"] {
        assert!(row.contains(needle), "FEATURES 预览行缺少 `{needle}`：{row}");
    }
    let manual = read("docs/USER-MANUAL.md");
    for needle in ["WebView2", "preview.engine", "两次", "禁脚本"] {
        assert!(manual.contains(needle), "USER-MANUAL 缺少 `{needle}`");
    }
    let spec = read("SPEC.md");
    for needle in ["FR-5.5a", "FR-5.5b", "FR-5.5c", "FR-5.5d", "pdc://"] {
        assert!(spec.contains(needle), "SPEC 缺少 `{needle}`");
    }
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("切片 G") && roadmap.contains("已交付（2026-12-03"),
        "ROADMAP §4.7 必须记录切片 G 的已交付状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("Web 预览") && changelog.contains("切片 G"),
        "CHANGELOG 必须记录切片 G 的 Web 预览"
    );
}

/// **ROADMAP 切片 G3（§4.7）**：纯预览页的代码、测试、文档三处必须同时存在。
///
/// 与上一条同一个目的：挡「代码做了、文档没写」与「文档说支持、代码没有」。
///
/// | 层 | 核对的点 |
/// |---|---|
/// | 纯逻辑 | `webpreview/pure.rs` 的导航栈 / 链接分类 / 标题栏 |
/// | 几何 | `preview::layout_full`（复用面板几何，不新增常量） |
/// | 接线 | `app.rs` 的进入 / 退出 / 导航 / IPC / 快捷键 |
/// | 文档 | FEATURES / USER-MANUAL / SPEC / ROADMAP / CHANGELOG |
///
/// # 红法
///
/// 在旧代码（没有 G3）上跑这条测试：`pure.rs` 不存在 → 第一条 `read` 失败；
/// 把 FEATURES 的「纯预览页」段删掉 → 文档断言失败。
#[test]
fn pure_preview_is_documented_with_entries_navigation_and_esc() {
    // ── 纯逻辑层 ────────────────────────────────────────────────────────
    let pure = read("crates/shell/src/webpreview/pure.rs");
    for needle in [
        "pub enum LinkAction",
        "pub fn link_action",
        "pub fn action_from_uri",
        "pub const MAX_DEPTH",
        "pub struct Stack",
        "pub struct Session",
        "pub fn navigate",
        "pub fn back",
        "pub fn forward",
        "Esc 退出",
    ] {
        assert!(pure.contains(needle), "webpreview/pure.rs 缺少 `{needle}`");
    }
    // ── 几何：复用预览面板的单一来源 ───────────────────────────────────
    let preview = read("crates/shell/src/preview.rs");
    for needle in ["pub fn layout_full", "full_window"] {
        assert!(preview.contains(needle), "preview.rs 缺少 `{needle}`");
    }
    // ── 接线层 ──────────────────────────────────────────────────────────
    let app = read("crates/shell/src/app.rs");
    for needle in [
        "fn enter_pure_preview",
        "fn exit_pure_preview",
        "fn apply_pure_current",
        "fn pure_activate",
        "fn pure_back",
        "fn pure_forward",
        "fn handle_pure_local_uri",
        "fn toggle_pure_preview",
        "ScrollOp::TogglePurePreview",
    ] {
        assert!(app.contains(needle), "app.rs 缺少 `{needle}`");
    }
    // 命令表 / 菜单（两条入口）与快捷键。
    let commands = read("crates/shell/src/commands.rs");
    for needle in ["TogglePurePreview", "纯预览页", "Ctrl+Shift+Alt+V"] {
        assert!(commands.contains(needle), "commands.rs 缺少 `{needle}`");
    }
    let menu = read("crates/shell/src/menu.rs");
    assert!(
        menu.contains("Command::TogglePurePreview"),
        "查看菜单必须登记纯预览页"
    );
    // WebView 宿主：纯预览页里拦下本地链接、转发 Alt+←/→。
    let host = read("crates/shell/src/webview_host.rs");
    for needle in ["fn set_pure", "WebEvent::Local", "fn open_local_file_at"] {
        assert!(host.contains(needle), "webview_host.rs 缺少 `{needle}`");
    }
    let ipc = read("crates/shell/src/webpreview/ipc.rs");
    for needle in ["pdc:nav:back", "pdc:nav:forward"] {
        assert!(ipc.contains(needle), "ipc.rs 缺少 `{needle}`");
    }
    // ── 测试名（本仓库的验收证据是测试名）──────────────────────────────
    let pixel = read("crates/shell/src/view/pixel_tests.rs");
    assert!(
        pixel.contains("pure_preview_covers_the_editor_and_hides_tabs_sidebars_and_status_bar"),
        "缺少纯预览页的像素验收"
    );
    // ── 文档 ────────────────────────────────────────────────────────────
    let features = read("docs/FEATURES.md");
    for needle in ["纯预览页", "Ctrl+Shift+Alt+V", "Alt+←"] {
        assert!(features.contains(needle), "FEATURES 缺少 `{needle}`");
    }
    let manual = read("docs/USER-MANUAL.md");
    for needle in ["纯预览页", "Alt+Enter", "Shift+单击"] {
        assert!(manual.contains(needle), "USER-MANUAL 缺少 `{needle}`");
    }
    let spec = read("SPEC.md");
    assert!(
        spec.contains("FR-5.5b") && spec.contains("纯预览页"),
        "SPEC 必须记录 FR-5.5b 的纯预览页"
    );
    let roadmap = read("ROADMAP.md");
    assert!(
        roadmap.contains("G3 纯预览页") && roadmap.contains("✅"),
        "ROADMAP §4.7 必须记录 G3 的交付状态"
    );
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("纯预览页"),
        "CHANGELOG 必须记录纯预览页（G3）"
    );
}
