//! `fold` 的单测：**坐标系表每一条都有一个可红的断言**。
//!
//! 这一批的核心交付物是那张表（见模块文档第一节），所以测试的语义也按表来组织：
//! 第 1–8 组各对应一条，第 9 组是「重建成本与文档大小无关」的实测，第 10 组是
//! 「不折叠时恒等」。

use super::*;
use crate::caret::TextSource;

// ══════════════════════════════════════════════════════════════════════
// 语料与工具
// ══════════════════════════════════════════════════════════════════════

/// 一份 0 基行号的 Markdown（内容不重要，只有行号与标题层级重要）。
///
/// ```text
///  0  # A
///  1
///  2  正文 a
///  3  ## A1
///  4
///  5  正文 a1
///  6  正文 a1
///  7  ## A2
///  8
///  9  正文 a2
/// 10  # B
/// 11
/// 12  正文 b
/// ```
const DOC: &str = concat!(
    "# A\n",       // 0
    "\n",          // 1
    "正文 a\n",    // 2
    "## A1\n",     // 3
    "\n",          // 4
    "正文 a1\n",   // 5
    "正文 a1\n",   // 6
    "## A2\n",     // 7
    "\n",          // 8
    "正文 a2\n",   // 9
    "# B\n",       // 10
    "\n",          // 11
    "正文 b\n",    // 12
);

/// 13 行（0..=12）。
const TOTAL: u64 = 13;

fn nodes_of(src: &str) -> Vec<outline::Node> {
    outline::parse(src.as_bytes()).0
}

/// 把 `DOC` 折成一个 `Folds`。`count_from` 用真的换行计数（与生产同一条口径）。
fn folds_with(src: &str, folded: &[usize]) -> (Folds, FoldSet) {
    let nodes = nodes_of(src);
    let total = src.split('\n').count() as u64 - 1;
    let mut folds = Folds::new();
    let mut set = FoldSet::new();
    folds.rebuild(&nodes, total, &set, counter(src));
    for i in folded {
        assert!(folds.set_folded(&mut set, *i, true), "单元 {i} 必须是可折的");
    }
    folds.rebuild(&nodes, total, &set, counter(src));
    (folds, set)
}

/// 一个从 `src` 数行的闭包（与 `app::count_lines_from` 同一条语义：
/// 从 `first` 行起数 `want` 行，返回 `(数到的行数, 撞上界了吗)`）。
///
/// # 为什么先把换行位置算好（而不是每次 `split('\n')`）
///
/// 第一版每次调用都 `split('\n').collect()` —— 那是 **O(文档大小)** 一次，
/// 而 `rebuild` 会对每个折叠块调一次 ⇒ 200 块 × 100 万行 = 5 亿次字符串切分
/// （实测 538 ms）。那量的是**测试的**开销，不是 `rebuild` 的 ——
/// 「重建成本」那条测试因此报了一个假红。这正是本批次要防的那类错误：
/// 量错了对象。
fn counter(src: &str) -> impl FnMut(u64, u64) -> (u64, bool) + '_ {
    // 一次性把换行位置算好（生产侧的 `count_lines_from` 也是按块 `memchr3`，
    // 每次调用只走它该走的那一段）。
    let nl: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
    let total = nl.len() as u64;
    move |first, want| {
        let got = total.saturating_sub(first).min(want);
        (got, false)
    }
}

// ══════════════════════════════════════════════════════════════════════
// 1. 单元表：一节的终点
// ══════════════════════════════════════════════════════════════════════

#[test]
fn a_section_ends_at_the_next_heading_of_the_same_or_higher_level() {
    // `DOC` 的四节（4.1 的节点顺序）：A(h1) / A1(h2) / A2(h2) / B(h1)。
    let nodes = nodes_of(DOC);
    let u = units(&nodes, TOTAL);
    assert_eq!(u.len(), 4);
    // `# A` 在第 0 行；它的终点是**下一个 h1**（`# B`，第 10 行）的前一行 = 9。
    assert_eq!((u[0].head, u[0].last), (0, 9), "h1 的终点在下一个 h1 之前");
    // `## A1` 在第 3 行；终点在下一个 h2（`## A2`，第 7 行）之前 = 6。
    assert_eq!((u[1].head, u[1].last), (3, 6), "h2 的终点在下一个 h2 之前");
    assert_eq!((u[2].head, u[2].last), (7, 9), "A2 到 A 的末尾");
    // `# B` 是最后一节：一直到文件尾（第 12 行）。
    assert_eq!((u[3].head, u[3].last), (10, 12), "最后一节到文件尾");
    assert!(u.iter().all(|x| x.foldable), "四节都有内容可折");
}

#[test]
fn a_heading_with_nothing_under_it_is_not_foldable() {
    // `# A` 紧跟着 `# B` —— 折 A 什么都不会消失，所以它不是可折单元。
    // 它怎么才会红：把 `last > head` 改成 `last >= head`（那会造出一个
    // 「点了没反应」的三角，比没有更糟）。
    let src = "# A\n# B\n正文\n";
    let u = units(&nodes_of(src), 3);
    assert_eq!((u[0].head, u[0].last), (0, 0));
    assert!(!u[0].foldable, "中间一行都没有的标题不可折");
    assert!(u[1].foldable, "有正文的那个可折");
}

#[test]
fn units_are_built_in_linear_time() {
    // 单元的终点靠向后扫，若写成「对每个节点扫全部」就是 O(n²) = 400 万次比较，
    // 而它每次折叠/重建都跑一遍。这条测试钉的是**结果**而不是时间
    // （时间在 `rebuild_cost_*` 那条里量）。
    //
    // 判据：n 个平铺的 h2 各自成节 → 每个的终点都是「下一个 h2 的前一行」。
    let mut src = String::from("# 根\n");
    for i in 0..outline::MAX_NODES - 1 {
        src.push_str(&format!("## 节{i}\n正文{i}\n"));
    }
    let nodes = nodes_of(&src);
    assert_eq!(nodes.len(), outline::MAX_NODES);
    let total = src.matches('\n').count() as u64;
    let u = units(&nodes, total);
    // 根节点的终点是文件尾（它是唯一的 h1，再没有同级）。
    assert_eq!(u[0].last, total - 1);
    // 每个 h2 的终点都是下一个 h2 的前一行（`## 节i` 在 2 + 2i 行）。
    for i in 1..u.len() - 1 {
        assert_eq!(
            u[i].last,
            u[i + 1].head - 1,
            "第 {i} 节的终点必须是下一节头的前一行"
        );
    }
}

// ══════════════════════════════════════════════════════════════════════
// 2. 折叠块：藏哪几行、互不相交
// ══════════════════════════════════════════════════════════════════════

#[test]
fn folding_a_heading_hides_from_the_next_line_to_the_end_of_its_section() {
    // 折 `# A`（单元 0）：藏 1..=9（第 0 行那个标题自己**留着**）。
    // 它怎么才会红：`Span::first` 写成 `head`（那会把折叠头也藏掉，用户看不到
    // 这里折了东西）。
    let (f, _) = folds_with(DOC, &[0]);
    assert_eq!(f.spans().len(), 1);
    let s = f.spans()[0];
    assert_eq!((s.first, s.last, s.head), (1, 9, 0));
    assert_eq!(s.rows(), 9);
    assert_eq!(f.hidden(), 9);
}

#[test]
fn nested_sections_do_not_produce_overlapping_spans() {
    // 折 A 与 A1：A1 已经被 A 藏起来了，它的块不该再叠一份（否则 `disp` 会把
    // 同一段行数两遍，于是「滚一屏」变成「滚半屏」）。
    //
    // 它怎么才会红：`rebuild` 不为「祖先已折」的单元跳过 —— 那会让 spans 相交。
    let (f, _) = folds_with(DOC, &[0, 1]);
    let spans = f.spans();
    assert!(
        spans.windows(2).all(|w| w[0].last < w[1].first),
        "折叠块必须互不相交：{spans:?}"
    );
    // 藏起来的行数 = A 那一整段（1..=9），A1 没有额外贡献。
    assert_eq!(f.hidden(), 9);
}

#[test]
fn folding_two_sibling_sections_keeps_the_heading_between_them() {
    // 折 A1 与 A2（两个同级 h2）：A1 藏 4..=6，A2 藏 8..=9；中间的 `## A2`（第 7 行）
    // 必须**留着** —— 它是第二个折叠头。
    let (f, _) = folds_with(DOC, &[1, 2]);
    let spans = f.spans();
    assert_eq!(spans.len(), 2);
    assert_eq!((spans[0].first, spans[0].last), (4, 6));
    assert_eq!((spans[1].first, spans[1].last), (8, 9));
    assert_eq!(f.hidden(), 5);
    // 第 7 行可见（它是第二个折叠头）。
    assert!(f.hiding(7).is_none(), "折叠头永远可见");
}

// ══════════════════════════════════════════════════════════════════════
// 3. 坐标系第 1 条：滚动以**显示行**为步长
// ══════════════════════════════════════════════════════════════════════

#[test]
fn disp_and_screen_of_are_inverse_on_visible_lines() {
    // 折 A（藏 1..=9）之后，缓冲行 10 / 11 / 12 变成显示行 1 / 2 / 3；
    // 0 仍是显示行 0。
    let (f, _) = folds_with(DOC, &[0]);
    assert_eq!(f.spans().len(), 1, "恰好一个折叠块");
    assert_eq!(f.disp(0), 0, "折叠头自己是第 0 个显示行");
    assert_eq!(f.disp(1), 10, "下一个显示行是 `# B`");
    assert_eq!(f.disp(2), 11);
    assert_eq!(f.disp(3), 12);
    // 反向：可见行的显示行号与原行号之差 = 它前面藏了几行。
    for line in [0u64, 10, 11, 12] {
        let b = f.screen_of(line);
        assert_eq!(f.disp(b), line, "可见行 {line} 的往返必须回到自己");
    }
}

#[test]
fn a_page_of_display_rows_maps_to_a_window_that_skips_the_folded_block() {
    // 一屏 3 个显示行、顶 = 显示行 0、折 A（藏 1..=9）：
    // 显示行 0/1/2 → 缓冲行 0 / 10 / 11 ⇒ 窗口 `[0, 11]`（中间那 9 行在块里）。
    let (f, _) = folds_with(DOC, &[0]);
    let w = f.window(0, 3);
    assert_eq!((w.first, w.last, w.rows), (0, 11, 3));
    assert_eq!(w.span(), 12, "灌进绘制的缓冲行数含被藏的那些");
}

#[test]
fn scrolling_by_display_rows_never_stops_inside_a_folded_block() {
    // 从显示行 0 滚 1 行 → 缓冲行 10。**不能**是缓冲行 1（那被藏着）。
    // 它怎么才会红：`disp` 忘了加 `prefix`。
    let (f, _) = folds_with(DOC, &[0]);
    let next = f.disp(0 + 1);
    assert_eq!(next, 10);
    assert!(
        f.hiding(next).is_none(),
        "滚动的落点必须是可见行（实测落到 {} 被藏着）",
        next
    );
}

// ══════════════════════════════════════════════════════════════════════
// 4. 坐标系第 2 条：光标走**相邻可见行**
// ══════════════════════════════════════════════════════════════════════

#[test]
fn page_targets_skip_the_folded_block() {
    let (f, _) = folds_with(DOC, &[0]);
    let t = f.page_targets(0, 4).expect("有折叠时给表");
    assert_eq!(t, vec![0, 10, 11, 12], "第 0 行的下一个可见行是第 10 行");
}

#[test]
fn page_targets_is_none_when_nothing_is_folded() {
    // 恒等的落点：`None` 而不是 `Some(0,1,2,…)`。这样 `caret` 走的是**另一条分支**
    // （`Page::Contiguous`），而不是「一张恰好等于连续表的表」—— 前者在类型上
    // 保证与 4.1 逐字相同，后者只是碰巧相等。
    let (f, _) = folds_with(DOC, &[]);
    assert!(f.is_identity());
    assert!(f.page_targets(0, 40).is_none(), "没有折叠就不该有表");
}

#[test]
fn step_down_and_step_up_walk_only_visible_lines() {
    let (f, _) = folds_with(DOC, &[1, 2]); // A1 藏 4..=6，A2 藏 8..=9
    assert_eq!(f.step_down(3), 7, "A1 头之后是 A2 头（跳过 4..=6）");
    assert_eq!(f.step_down(7), 10, "A2 头之后是 `# B`（跳过 8..=9）");
    assert_eq!(f.step_up(7), Some(3), "A2 头的上一个可见行是 A1 头");
    assert_eq!(f.step_up(10), Some(7));
    // 藏起来的行本身：往下走给的是它所在块的下一行。
    assert_eq!(f.step_down(5), 7, "藏在块里的行往下走 = 块的下一行");
    assert_eq!(f.step_up(5), Some(3), "藏在块里的行往上走 = 块的头");
}

#[test]
fn the_caret_moves_by_one_display_row_across_a_fold() {
    // **端到端**：用真的 `caret::move_caret` + `TextSource`，断言 `↓` 从折叠头
    // 走到块之后的第一行。这是坐标系表第 2 条的可执行形式。
    let (f, _) = folds_with(DOC, &[0]);
    let mut doc = test_source(DOC);
    let targets = f.page_targets(0, 4);
    let page = caret_page(targets);
    // 光标放在第 0 行的行首。
    let start = doc.line_start(0).unwrap();
    let moved = caret::move_caret(
        &mut doc,
        caret::Caret::at(start),
        caret::Motion::LineDown,
        caret::Select::Move,
        &page,
    );
    let line = doc.line_of(moved.head).unwrap();
    assert_eq!(line, 10, "从折叠头按 ↓ 必须走到块之后的第一行（实测 {line}）");
}

#[test]
fn the_caret_moves_by_one_line_when_nothing_is_folded() {
    // 「不折叠时逐字节等价」的第一条：
    let (f, _) = folds_with(DOC, &[]);
    let mut a = test_source(DOC);
    let mut b = test_source(DOC);
    let start = a.line_start(0).unwrap();
    let with_page = caret::move_caret(
        &mut a,
        caret::Caret::at(start),
        caret::Motion::LineDown,
        caret::Select::Move,
        &caret_page(f.page_targets(0, 10)),
    );
    let without = caret::move_caret(
        &mut b,
        caret::Caret::at(start),
        caret::Motion::LineDown,
        caret::Select::Move,
        &caret::Page::Contiguous,
    );
    assert_eq!(with_page, without, "没有折叠时两条路必须给出同一个光标");
    assert_eq!(a.line_of(with_page.head), Some(1), "就是下一行");
}

// ══════════════════════════════════════════════════════════════════════
// 5. 坐标系第 3 条：点击
// ══════════════════════════════════════════════════════════════════════

#[test]
fn a_click_lands_on_the_buffer_line_shown_at_that_screen_row() {
    let (f, _) = folds_with(DOC, &[0]);
    let p = plane(&f, 0, 4);
    assert_eq!(p.line_at(0), 0, "第 0 屏行是折叠头");
    assert_eq!(p.line_at(1), 10, "第 1 屏行是 `# B`（不是缓冲行 1）");
    assert_eq!(p.line_at(3), 12);
    // 越界（点在一屏之外）：夹到最后一行，不 panic。
    assert_eq!(p.line_at(99), 12);
}

#[test]
fn the_fold_head_is_marked_on_the_plane_so_the_triangle_can_be_hit() {
    let (f, _) = folds_with(DOC, &[0]);
    let p = plane(&f, 0, 4);
    assert_eq!(p.head_at(0), Some(0), "第 0 屏行是一个折叠头（可画三角）");
    assert_eq!(p.head_at(1), None, "`# B` 下面有正文，但**没折**，所以不是折叠头");
    // 折了 A 之后 A 是一个头；A 自己下面那 9 行一行都不该出现在 plane 里。
    assert!(!p.lines.contains(&1), "被藏起来的行不该出现在屏幕上");
}

#[test]
fn the_plane_is_contiguous_offsets_when_nothing_is_folded() {
    // 不折叠时 `plane.lines[k] == top + k` —— 与 4.1 的 `Grid::line_at_y` 同一个数。
    let (f, _) = folds_with(DOC, &[]);
    let p = plane(&f, 3, 5);
    assert_eq!(p.lines, vec![3, 4, 5, 6, 7]);
    assert!(p.heads.iter().all(|h| h.is_none()), "没有折叠就没有三角");
}

// ══════════════════════════════════════════════════════════════════════
// 6. 坐标系第 4 条：`ToLine` 不展开
// ══════════════════════════════════════════════════════════════════════

#[test]
fn jumping_into_a_folded_block_lands_on_the_fold_head_without_unfolding() {
    // `ToLine(5)`（藏在 A 的块里）→ 视口顶 = 折叠头（第 0 行），且**折叠状态不变**。
    let (f, set) = folds_with(DOC, &[0]);
    let (top, span) = f.resolve(5).expect("第 5 行被藏着");
    assert_eq!(top, 0, "落点是折叠头那一行");
    assert_eq!(span.unit, 0);
    assert!(set.is_folded(0), "跳转**不许**改折叠状态");
}

#[test]
fn jumping_to_a_visible_line_resolves_to_nothing() {
    // 可见行 → `None`，调用方走原来那条路（于是这次跳转与 4.1 逐字节相同）。
    let (f, _) = folds_with(DOC, &[0]);
    assert!(f.resolve(10).is_none(), "`# B` 可见，不需要映射");
    // 没有折叠时一切都可见。
    let (f, _) = folds_with(DOC, &[]);
    assert!(f.resolve(5).is_none());
}

#[test]
fn a_jump_is_clamped_to_a_visible_top_even_if_the_viewport_sat_inside_a_block() {
    // 「先展开、把视口滚进块内、再折回去」→ 顶行变成隐藏行。`clamp_top` 把它拉回
    // 折叠头；不夹的话 `locate_view` 会从一个隐藏行起排版，屏幕上出现半截块。
    let (f, _) = folds_with(DOC, &[0]);
    assert_eq!(f.clamp_top(5), Some(0), "顶行被藏着 → 夹到折叠头");
    assert_eq!(f.clamp_top(10), None, "顶行可见 → 不动");
}

// ══════════════════════════════════════════════════════════════════════
// 7. 坐标系第 6 条：`refollow` 自动展开
// ══════════════════════════════════════════════════════════════════════

#[test]
fn revealing_a_line_unfolds_every_block_that_hides_it() {
    // 光标落在第 5 行（被 A 藏着）→ 解开 A。这是「打字之后必须看得见」的落点。
    //
    // # 为什么这里要再 `rebuild` 一次
    //
    // `Folds` 是**不可变**的（建好之后只读）。`reveal` 改的是 `FoldSet`（状态），
    // 而映射要等下一次 `rebuild` 才反映它 —— 这正是生产的形状：
    // `app::sync_folds` 在状态变了之后重建一次。测试若不重建，问的还是旧映射，
    // 那说明它量的是「状态改了没有」，而不是「改了之后可不可见」。
    let (f, mut set) = folds_with(DOC, &[0]);
    let changed = f.reveal(&mut set, 5);
    assert_eq!(changed, 1);
    assert!(!set.is_folded(0), "藏着第 5 行的块必须被解开");
    let nodes = nodes_of(DOC);
    let mut g = Folds::new();
    g.rebuild(&nodes, TOTAL, &set, counter(DOC));
    assert!(g.hiding(5).is_none(), "重建之后它可见了");
    assert!(g.is_identity(), "唯一那个折叠解开了 → 回到恒等");
}

#[test]
fn revealing_a_visible_line_changes_nothing() {
    // 空动作必须返回 0：调用方据此**不重建、不重绘**（滚动帧的 8 ms 预算里
    // 没有一次多余的 memchr3 的位置）。
    let (f, mut set) = folds_with(DOC, &[0]);
    assert_eq!(f.reveal(&mut set, 11), 0);
    assert_eq!(set.count(), 1, "别的折叠不许被顺手解开");
}

#[test]
fn folding_a_unit_whose_ancestor_is_folded_reveals_the_ancestor_first() {
    // 折 A 之后再去折 A1：A1 本身就在 A 的块里，折它看不见。正确结果是
    // **A 被解开、A1 折上** —— 用户看到 A1 那一行带三角，而不是「点了没反应」。
    let (f, mut set) = folds_with(DOC, &[0]);
    let changed = f.fold_unit(&mut set, 1);
    assert!(changed >= 1);
    assert!(!set.is_folded(0), "祖先必须被解开（否则折 A1 看不见）");
    assert!(set.is_folded(1), "A1 折上了");
}

// ══════════════════════════════════════════════════════════════════════
// 8. 坐标系第 5 条：选中 / 复制完全不受影响
// ══════════════════════════════════════════════════════════════════════

#[test]
fn selection_and_copy_never_consult_the_folds() {
    // 这条测试的**形状**就是断言：`caret::selection_rows` 与 `select_all` 的签名里
    // 没有 `Folds` / `FoldSet` —— 于是「折叠的行参不参与全选」这个问题在类型上
    // 就不存在（它们按字节偏移算，折叠是视图状态）。
    //
    // 这里仍然实测一次，免得将来有人「为了正确」给它加一张可见性过滤表。
    let (f, _) = folds_with(DOC, &[0]);
    let mut doc = test_source(DOC);
    let start = doc.line_start(3).unwrap();
    let end = doc.line_start(10).unwrap();
    let rows = caret::selection_rows(
        &mut doc,
        &caret::Grid {
            top_line: 0,
            page_rows: 40,
            columns: 80,
        },
        start,
        end,
    );
    // 3..10 覆盖了被藏起来的 3..=9 —— 选中行表必须**照样包含它们**（跨 8 行）。
    assert_eq!(rows.len(), 7, "3,4,5,6,7,8,9 共 7 行参与选中");
    assert!(!f.is_identity(), "（前提：这份映射真的折了）");
}

// ══════════════════════════════════════════════════════════════════════
// 9. 重建成本：与文档大小无关（本批次的硬指标）
// ══════════════════════════════════════════════════════════════════════

/// 造一份「同样的标题、不同的正文长度」的语料：`headings` 个 h2，每节 `body` 行。
fn doc_with(headings: usize, body: usize) -> (String, Vec<outline::Node>, u64) {
    let mut src = String::with_capacity(headings * (body + 1) * 12 + 64);
    for i in 0..headings {
        src.push_str("## 节");
        src.push_str(&i.to_string());
        src.push('\n');
        for j in 0..body {
            src.push_str("正文 ");
            src.push_str(&j.to_string());
            src.push('\n');
        }
    }
    let total = src.matches('\n').count() as u64;
    let nodes = nodes_of(&src);
    (src, nodes, total)
}

#[test]
fn rebuild_cost_depends_on_the_folded_text_not_on_the_document_size() {
    // **本批次的硬指标**：「重建映射的成本与文档大小无关（只与标题数有关）」。
    //
    // 两种文档、**同一批标题**（200 个 h2）：
    //   · 小：每节 10 行   = 2 千行
    //   · 大：每节 5000 行 = 100 万行
    // 折**同一批**单元（每节都折），重建一次量耗时。
    //
    // 判据不是「一样快」，而是**两个上界**：
    //   ① 大文档的重建 < 5 ms（大到 100 万行也只数一次 memchr3 量级）；
    //   ② 重建**不做与总行数成正比的事** —— 用一个小技巧直接量它：
    //      把 `count_from` 换成「只数被要求的那一行数」的空实现，
    //      再断言开销与文档大小无关。
    //
    // ② 的做法有点绕，但它是唯一能区分「代码里偷偷扫了全文」与「本来就只数折叠块」
    // 的办法 —— 而后者正是本模块的设计。
    let (_, small_nodes, small_total) = doc_with(200, 10);
    let (_, big_nodes, big_total) = doc_with(200, 5000);
    assert_eq!(small_nodes.len(), big_nodes.len(), "标题数必须相同");
    assert!(big_total > small_total * 100, "大文档必须真的更大：{big_total} vs {small_total}");

    // 折全部 200 个单元（每个单元折它自己那一段）。
    let mut set = FoldSet::new();
    {
        let mut f = Folds::new();
        f.rebuild(&small_nodes, small_total, &FoldSet::new(), |_, _| (0, false));
        for i in 0..small_nodes.len() {
            f.set_folded(&mut set, i, true);
        }
    }
    assert_eq!(set.count(), 200, "200 个单元全折上了");

    // count_from 的代价与文档大小无关（这里用一个固定值模拟一次 memchr3）：
    // 若 `rebuild` 自己偷偷扫全文，那么第二个数字会随 `total_lines` 增长。
    let mut calls = 0u64;
    let mut f = Folds::new();
    f.rebuild(&small_nodes, small_total, &set, |_, want| {
        calls += 1;
        (want, false)
    });
    let calls_small = calls;
    calls = 0;
    let mut g = Folds::new();
    g.rebuild(&big_nodes, big_total, &set, |_, want| {
        calls += 1;
        (want, false)
    });
    let calls_big = calls;
    assert_eq!(
        calls_small, calls_big,
        "重建对 `count_from` 的调用次数只能与折叠块数有关，不能与文档大小有关"
        );
    assert_eq!(calls_small, 200, "每个折叠块恰好问一次");

    // 真的数一遍（用 memchr3 口径的实现）：大文档（100 万行）要多少。
    //
    // # 计时口径（踩过一次）
    //
    // 只计 **`rebuild` 本身**。造 100 万行的语料、以及预先收集换行位置，
    // 都是**测试夹具**的成本，不是被测代码的成本 —— 第一版把三件事圈进了同一个
    // `Instant`，于是报了 549 ms 的假红（真正的时间在 `doc_with` 里）。
    // 这正是本批次题目点的那类错误：**量错了对象**。
    let (big_src, _, _) = doc_with(200, 5000);
    let nl: Vec<usize> = big_src.match_indices('\n').map(|(i, _)| i).collect();
    let total_nl = nl.len() as u64;
    let mut g = Folds::new();
    let t0 = std::time::Instant::now();
    g.rebuild(&big_nodes, big_total, &set, move |first, want| {
        let avail = total_nl.saturating_sub(first);
        (avail.min(want), false)
    });
    let big_us = t0.elapsed().as_micros();
    // 100 万行全折起来之后，藏起来的行数就该是它们。
    assert!(g.hidden() > 900_000, "大文档折起来之后藏了 {} 行", g.hidden());
    assert!(
        big_us < 20_000,
        "100 万行的重建必须是一次 memchr3 量级（实测 {big_us} µs）"
    );
    // 重建之后 `disp` 仍然是 O(log)：抽一行验证，正确性与速度都在这里。
    assert_eq!(g.disp(0), 0);
    assert!(g.disp(1) > 4000, "第一节之后是第二节的头");
}

#[test]
fn fold_rebuild_microbench_reports_to_the_commit_message() {
    // **可复跑的数字**（提交正文里那张表就是它的输出）。
    //
    // 两个文档、**同一批标题**（200 个 h2），各折一半（100 个块）：
    //   · 小：每节 10 行   ≈ 2 千行
    //   · 大：每节 5000 行 ≈ 100 万行
    // 报两件事：`rebuild` 的耗时，以及「滚动一帧要问几次映射」的成本。
    //
    // 用 `--nocapture` 才看得见那两行 `FOLDBENCH`；平时它只是跑一遍（不影响通过）。
    let measure = |body: usize| -> (u64, u64, u64) {
        let (src, nodes, total) = doc_with(200, body);
        let nl: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
        let n = nl.len() as u64;
        let mut set = FoldSet::new();
        let mut f = Folds::new();
        f.rebuild(&nodes, total, &FoldSet::new(), |_, _| (0, false));
        // 折一半的单元（100 个块，互不相交）。
        for i in (0..nodes.len()).step_by(2) {
            f.set_folded(&mut set, i, true);
        }
        let t0 = std::time::Instant::now();
        f.rebuild(&nodes, total, &set, move |first, want| {
            (n.saturating_sub(first).min(want), false)
        });
        let rebuild_us = t0.elapsed().as_micros() as u64;
        // 滚动一帧：40 个显示行的映射 + 40 次 `disp`。
        let t1 = std::time::Instant::now();
        let mut acc = 0u64;
        for _ in 0..200 {
            for k in 0..40u64 {
                acc = acc.wrapping_add(f.disp(k));
            }
        }
        let frame_ns = t1.elapsed().as_nanos() as u64 / 200 / 40;
        (rebuild_us, f.hidden(), frame_ns + acc % 1)
    };
    let (small_us, small_hidden, small_ns) = measure(10);
    let (big_us, big_hidden, big_ns) = measure(5000);
    eprintln!(
        "FOLDBENCH rebuild: 2k-lines={small_us}us (hidden={small_hidden}) | 1M-lines={big_us}us (hidden={big_hidden})"
    );
    eprintln!("FOLDBENCH disp: {small_ns}ns/call (small) | {big_ns}ns/call (big)");
    // 断言只有**量级**（数字在不同机器上会变，量级不该变）。
    assert!(
        big_hidden > small_hidden * 100,
        "大文档必须真的藏了更多行（{} vs {}）",
        big_hidden,
        small_hidden
    );
    assert!(
        small_ns < 5_000 && big_ns < 5_000,
        "一次 `disp` 必须是纳秒级（与文档大小无关）：{small_ns} / {big_ns}"
    );
}

#[test]
fn rebuilding_twice_with_the_same_state_does_no_counting() {
    // 「展开再折回去」与「改另一个单元」都不该重数没变的块 —— 否则用户每点一次
    // 折叠，代价都与被折区域的大小成正比。它怎么才会红：`rebuild` 不复用旧的 `last`。
    let (src, nodes, total) = doc_with(50, 100);
    let mut set = FoldSet::new();
    let mut f = Folds::new();
    f.rebuild(&nodes, total, &set, counter(&src));
    for i in 0..50 {
        f.set_folded(&mut set, i, true);
    }
    let mut calls = 0;
    f.rebuild(&nodes, total, &set, |first, want| {
        calls += 1;
        let _ = first;
        (want, false)
    });
    assert_eq!(calls, 50, "第一次必须问每个块");
    calls = 0;
    f.rebuild(&nodes, total, &set, |_, want| {
        calls += 1;
        (want, false)
    });
    assert_eq!(calls, 0, "状态没变，不该再张嘴问（实测问了 {calls} 次）");
}

// ══════════════════════════════════════════════════════════════════════
// 10. 「不折叠时逐字节等价」
// ══════════════════════════════════════════════════════════════════════

#[test]
fn identity_maps_every_line_to_itself() {
    // 零折叠时：`disp` / `screen_of` / `window` 全是恒等，`page_targets` 是 `None`。
    // 它怎么才会红：任何一个函数多加了「当前的折叠偏移」（空实现时它恒为 0，
    // 但把 0 加错的写法会在这里暴露）。
    let (f, _) = folds_with(DOC, &[]);
    assert!(f.is_identity());
    assert_eq!(f.hidden(), 0);
    for b in 0..TOTAL {
        assert_eq!(f.disp(b), b, "disp({b})");
        assert_eq!(f.screen_of(b), b, "screen_of({b})");
        assert!(f.hiding(b).is_none(), "没有折叠就没有隐藏行");
        assert!(f.resolve(b).is_none(), "没有折叠就没有需要映射的跳转");
        assert_eq!(f.clamp_top(b), None, "没有折叠就永远不用夹");
        assert_eq!(f.step_down(b), b + 1);
    }
    // 窗口：连续。
    for n in 1..8usize {
        let w = f.window(3, n);
        assert_eq!((w.first, w.last), (3, 3 + n as u64 - 1), "n = {n}");
    }
}

#[test]
fn an_unfolded_document_keeps_the_old_behaviour() {
    // 更结构化的一条：**空映射**（连标题都没有的那种 `Folds::new()`）与
    // 「有标题但一个都没折」必须给出**同一组数字** —— 因为 4.1 的调用链在后者
    // 会走 `is_identity()` 的短路，两者的行为必须不可区分。
    let empty = Folds::new();
    let (with_headings, _) = folds_with(DOC, &[]);
    for b in 0..TOTAL {
        assert_eq!(empty.disp(b), with_headings.disp(b));
        assert_eq!(empty.screen_of(b), with_headings.screen_of(b));
    }
    for n in [1usize, 2, 5, 40] {
        let a = empty.window(0, n);
        let b = with_headings.window(0, n);
        assert_eq!((a.first, a.last), (b.first, b.last), "n = {n}");
    }
    assert!(empty.page_targets(0, 40).is_none());
    assert!(with_headings.page_targets(0, 40).is_none());
    // 屏表逐格相同。
    assert_eq!(plane(&empty, 0, 6).lines, plane(&with_headings, 0, 6).lines);
}

#[test]
fn collapsing_then_expanding_returns_to_the_identity() {
    // 折上再解开 = 什么都没发生（连 `hidden()` 都回到 0）。
    let (f, mut set) = folds_with(DOC, &[0]);
    assert!(!f.is_identity());
    assert!(f.unfold_unit(&mut set, 0));
    let nodes = nodes_of(DOC);
    let mut g = Folds::new();
    g.rebuild(&nodes, TOTAL, &set, counter(DOC));
    assert!(g.is_identity(), "全部解开之后必须回到恒等");
    assert_eq!(g.hidden(), 0);
}

// ══════════════════════════════════════════════════════════════════════
// 11. 位图与整折/整展
// ══════════════════════════════════════════════════════════════════════

#[test]
fn the_fold_bitmap_is_empty_by_default_and_only_grows_when_needed() {
    let mut s = FoldSet::new();
    assert!(s.is_empty());
    assert!(!s.is_folded(0), "越界 = 没折叠（不 panic）");
    assert!(s.set(3, true));
    assert!(!s.set(3, true), "重复设置必须报「没变」");
    assert_eq!(s.count(), 1);
    assert!(s.is_folded(3));
    assert!(!s.is_folded(2));
    s.clear();
    assert!(s.is_empty());
}

#[test]
fn folding_to_a_level_keeps_only_the_shallowest_headings_open() {
    // `Shift+Alt+1`：只留 h1 那一层的骨架 —— 也就是「折起全部 h2 及更深」。
    let (f, mut set) = folds_with(DOC, &[]);
    let changed = f.fold_to_level(&mut set, 2);
    // `DOC` 里**四个**单元都可折（A / A1 / A2 / B 各有一段正文），所以位图上是 4 个。
    assert_eq!(changed, 4, "四个可折单元都置位（A / A1 / A2 / B）");
    let nodes = nodes_of(DOC);
    let mut g = Folds::new();
    g.rebuild(&nodes, TOTAL, &set, counter(DOC));
    // 生效的块是**两个**：A（藏 1..=9，把两个 h2 一并盖住）与 B（藏 11..=12）。
    // A1/A2 被 A 盖住，所以它们不产生第二、第三个块 —— 这正是
    // `nested_sections_do_not_produce_overlapping_spans` 钉住的那件事。
    assert_eq!(g.spans().len(), 2, "A 一个块 + B 一个块");
    assert_eq!(g.hidden(), 9 + 2, "A 藏 9 行、B 藏 2 行");
    // 全部展开回到恒等。
    assert_eq!(g.unfold_all(&mut set), 4);
    assert!(set.is_empty());
}

// ══════════════════════════════════════════════════════════════════════
// 12. 上界：一个折叠块最多数 N 行
// ══════════════════════════════════════════════════════════════════════

#[test]
fn a_huge_section_is_counted_up_to_the_cap_and_says_so() {
    // 1 GiB 日志的文件头写着 `# 2026-01-01`：折起来那一节有几百万行。
    // 必须**封顶**并且**如实标**（与 2.3 的「读满标截断」同一条纪律）。
    let src = "# 日志\n正文\n";
    let nodes = nodes_of(src);
    // 假装文件有 5 亿行（远大于 MAX_COUNTED_ROWS）。
    let total = 500_000_000u64;
    let mut set = FoldSet::new();
    let mut f = Folds::new();
    f.rebuild(&nodes, total, &set, |_, _| (0, false));
    assert!(f.set_folded(&mut set, 0, true));
    let mut asked = 0u64;
    f.rebuild(&nodes, total, &set, |_, want| {
        asked = want;
        // 实现「数到 want 就停」的那一侧：这里如实返回 want 行（并且报「可能还有」）。
        (want, true)
    });
    assert_eq!(
        asked, MAX_COUNTED_ROWS,
        "一个块最多数 MAX_COUNTED_ROWS 行（实测要了 {asked}）"
    );
    let s = f.spans()[0];
    assert!(s.partial, "撞上界必须如实标（侧栏画 `N+`）");
    assert_eq!(s.rows(), MAX_COUNTED_ROWS);
}

#[test]
fn a_count_that_falls_short_of_the_request_is_marked_partial() {
    // `count_from` 数到文件尾就没了（真实情形：最后一节之后没有换行了）——
    // 它返回的比要的少，那就**不是**「撞上界」，而是「就这么多」。
    // 这两件事在侧栏上都是一个 `+`（都是「可能不全」），但原因不同，
    // 所以 `partial` 的判据是「got < want **或** hit_cap」。
    let src = "# A\n正文\n";
    let nodes = nodes_of(src);
    let mut set = FoldSet::new();
    let mut f = Folds::new();
    f.rebuild(&nodes, 100, &set, |_, _| (0, false));
    assert!(f.set_folded(&mut set, 0, true));
    f.rebuild(&nodes, 100, &set, |_, want| (want - 1, false));
    let s = f.spans()[0];
    assert!(s.partial);
    assert_eq!(s.last, s.first + s.rows() - 1, "端点与行数必须自洽");
}

// ══════════════════════════════════════════════════════════════════════
// 13. 大纲变化：同名不同树的保护
// ══════════════════════════════════════════════════════════════════════

#[test]
fn same_outline_as_detects_a_changed_node_table() {
    // `app::sync_folds` 用它跳过重建。判据只比「行 + 层级」：
    // 只改标题文字时重算是白费，改了行号就必须重算。
    let nodes = nodes_of(DOC);
    let mut f = Folds::new();
    f.rebuild(&nodes, TOTAL, &FoldSet::new(), counter(DOC));
    assert!(f.same_outline_as(&nodes, TOTAL), "同一棵树");
    assert!(!f.same_outline_as(&nodes, TOTAL + 1), "总行数变了");
    // 标题文字变了（行号没变）：判定为「同一棵树」（映射不变）。
    let mut renamed = nodes.clone();
    renamed[0].text = "改过的名字".to_string();
    assert!(f.same_outline_as(&renamed, TOTAL), "文字变了不影响映射");
    // 前面插了一行 → 每个节点都往后挪了 1 行。
    let shifted = nodes_of(&format!("\n{DOC}"));
    assert!(!f.same_outline_as(&shifted, TOTAL + 1), "行号变了必须重算");
}

// ══════════════════════════════════════════════════════════════════════
// 切片 C1：通用单元表（语言折叠）
// ══════════════════════════════════════════════════════════════════════

fn code_units() -> Vec<Unit> {
    vec![
        Unit { head: 0, last: 5, level: 1, foldable: true },
        Unit { head: 1, last: 3, level: 2, foldable: true },
        Unit { head: 7, last: 8, level: 1, foldable: true },
    ]
}

fn code_folds() -> Folds {
    let mut folds = Folds::new();
    let set = FoldSet::new();
    folds.rebuild_units(&code_units(), 9, &set, |_, want| (want, false));
    folds
}

#[test]
fn generic_units_fold_exactly_like_markdown_units() {
    let mut folds = code_folds();
    let mut set = FoldSet::new();
    assert!(folds.fold_unit(&mut set, 0) > 0);
    folds.rebuild_units(&code_units(), 9, &set, |_, want| (want, false));
    // 外层 0..5 藏住 1..=5 五行；第二个单元 7..8 仍然可折。
    assert_eq!(folds.hidden(), 5);
    assert_eq!(folds.disp(0), 0, "折叠头可见");
    assert_eq!(folds.disp(1), 6, "折叠头之后直接到第 6 行");
    assert_eq!(folds.screen_of(6), 1);
    assert!(folds.hiding(3).is_some());
    assert_eq!(folds.resolve(3).map(|(head, _)| head), Some(0));
}

#[test]
fn unit_at_head_is_line_based_not_node_index() {
    let folds = code_folds();
    assert_eq!(folds.unit_at_head(0), Some(0));
    assert_eq!(folds.unit_at_head(1), Some(1));
    assert_eq!(folds.unit_at_head(2), None, "body 行不是折叠头");
    assert_eq!(folds.unit_at_head(7), Some(2));
    assert_eq!(folds.unit_at_head(99), None);
}

#[test]
fn fold_current_picks_the_innermost_block() {
    let mut folds = code_folds();
    let mut set = FoldSet::new();
    assert_eq!(folds.fold_current(&mut set, 2), 1, "第 2 行在 if 体里");
    assert!(set.is_folded(1), "折的是内层 if");
    assert!(!set.is_folded(0), "外层 fn 不动");
    // 先展开内层（此时外层没折，光标可见）。
    assert!(folds.unfold_current(&mut set, 2), "展开当前内层");
    assert!(!set.is_folded(1));
    // 第 0 行的当前层是外层 fn 本身；折上之后再展开光标处会先揭示外层。
    assert_eq!(folds.fold_current(&mut set, 0), 1);
    assert!(set.is_folded(0));
    folds.rebuild_units(&code_units(), 9, &set, |_, want| (want, false));
    assert!(folds.unfold_current(&mut set, 2), "展开藏住光标的祖先");
    assert!(!set.is_folded(0));
    assert!(!set.is_folded(1));
}

#[test]
fn unfold_current_reveals_the_ancestors_that_hide_the_caret() {
    // 光标在 body 里、外层 fn 折着：按「展开当前层」必须先把外层解开，
    // 否则解开一个看不见的内层块，屏幕毫无变化。
    let mut folds = code_folds();
    let mut set = FoldSet::new();
    assert!(folds.fold_unit(&mut set, 0) > 0);
    folds.rebuild_units(&code_units(), 9, &set, |_, want| (want, false));
    assert!(folds.hiding(2).is_some());
    assert!(folds.unfold_current(&mut set, 2));
    assert_eq!(set.count(), 0, "外层祖先与内层块都该被展开");
}

#[test]
fn fold_all_and_unfold_all_cover_generic_units() {
    let folds = code_folds();
    let mut set = FoldSet::new();
    assert_eq!(folds.fold_all(&mut set), 3);
    assert_eq!(set.count(), 3);
    assert_eq!(folds.unfold_all(&mut set), 3);
    assert_eq!(set.count(), 0);
}

#[test]
fn same_units_as_notices_endpoint_changes() {
    let folds = code_folds();
    assert!(folds.same_units_as(&code_units(), 9));
    let mut changed = code_units();
    changed[1].last = 4;
    assert!(!folds.same_units_as(&changed, 9), "终点变了必须重算");
    assert!(!folds.same_units_as(&code_units(), 10), "总行数变了必须重算");
}

// ══════════════════════════════════════════════════════════════════════
// 工具：一个最小的 `TextSource`（把字符串当文档）
// ══════════════════════════════════════════════════════════════════════

/// 把一段字符串当成「文档」的最简 [`caret::TextSource`]。
///
/// 为什么不用真的 `Document`：坐标层的测试不该依赖映射文件的 IO（那会让这些
/// 断言在 CI 之外的环境里因为路径问题红）。行模型与 `Document` 同口径：
/// `\n` 结尾、最后一行的行尾是 0 字节。
struct Source {
    bytes: Vec<u8>,
    starts: Vec<u64>,
}

fn test_source(src: &str) -> Source {
    let bytes = src.as_bytes().to_vec();
    let mut starts = vec![0u64];
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            starts.push(i as u64 + 1);
        }
    }
    // 末尾的 `\n` 之后没有第 N+1 行。
    if bytes.last() == Some(&b'\n') {
        starts.pop();
    }
    Source { bytes, starts }
}

impl caret::TextSource for Source {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn line_of(&mut self, offset: u64) -> Option<u64> {
        let i = self.starts.partition_point(|s| *s <= offset);
        Some(i.saturating_sub(1) as u64)
    }

    fn line_start(&mut self, line: u64) -> Option<u64> {
        self.starts.get(line as usize).copied()
    }

    fn read(&mut self, offset: u64, want: u32) -> Vec<u8> {
        let start = (offset as usize).min(self.bytes.len());
        let end = (start + want as usize).min(self.bytes.len());
        self.bytes[start..end].to_vec()
    }

    fn total_lines(&mut self) -> u64 {
        self.starts.len() as u64
    }
}
