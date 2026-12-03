//! `tabmanage` 的单测：每一组对应模块文档「红法」表里的一行。

use super::*;

fn facts<'a>(path: Option<&'a str>, dirty: bool) -> TabFacts<'a> {
    TabFacts {
        title: "a.txt",
        path,
        untitled_ordinal: 1,
        dirty,
        readonly: false,
        pinned: false,
    }
}

// ── tooltip ─────────────────────────────────────────────────────────────

#[test]
fn a_tooltip_needs_the_delay_and_then_stays_while_the_pointer_rests() {
    let mut tip = Tooltip::new();
    assert_eq!(tip.visible(), None, "刚进入时什么都不显示");
    assert!(tip.hover(Some(2), 1_000), "换了标签 → 状态变化");
    assert_eq!(tip.delay_left(1_000), Some(TIP_DELAY_MS));
    // 599 ms 还不到。
    assert!(!tip.tick(1_000 + TIP_DELAY_MS - 1), "差 1 ms 不该显示");
    assert_eq!(tip.visible(), None);
    // 同一个标签上的重复移动**不重置**计时。
    assert!(!tip.hover(Some(2), 1_400), "同一个标签 → 不算变化");
    assert_eq!(
        tip.delay_left(1_400),
        Some(TIP_DELAY_MS - 400),
        "停留中的重复移动不能把等待清零"
    );
    // 到点。
    assert!(tip.tick(1_000 + TIP_DELAY_MS), "满 600 ms 要显示");
    assert_eq!(tip.visible(), Some(2));
    assert!(tip.is_shown());
    assert_eq!(tip.delay_left(9_999), None, "已经显示 → 不需要定时器");
    // 再 tick 一次不该「再次变化」。
    assert!(!tip.tick(9_999));
    // 换到另一个标签 → 重新计时且立刻收起。
    assert!(tip.hover(Some(3), 10_000));
    assert_eq!(tip.visible(), None, "换标签要重新等 600 ms");
    assert!(tip.hover(None, 10_100));
    assert_eq!(tip.target(), None);
}

#[test]
fn leaving_the_tab_hides_the_tooltip_at_once() {
    let mut tip = Tooltip::new();
    tip.hover(Some(1), 0);
    tip.tick(TIP_DELAY_MS);
    assert!(tip.is_shown());
    // 离开标签栏（hover(None)）—— 不需要等，立刻消失。
    assert!(tip.hover(None, TIP_DELAY_MS + 1));
    assert!(!tip.is_shown());
    assert_eq!(tip.visible(), None);
    assert_eq!(tip.delay_left(TIP_DELAY_MS + 2), None, "离开后不装定时器");
}

#[test]
fn clicking_or_opening_a_menu_hides_a_shown_tooltip() {
    let mut tip = Tooltip::new();
    tip.hover(Some(0), 0);
    tip.tick(TIP_DELAY_MS);
    // 点击：hide 报告「之前是显示着的」，调用方据此重画一次。
    assert!(tip.hide(), "收起已显示的提示要报告变化");
    assert_eq!(tip.visible(), None);
    // 再 hide 一次不报告（没有变化就不该刷屏）。
    assert!(!tip.hide(), "已经收起时再收起不算变化");
    // 打开右键菜单的情形：同样一条 hide。
    tip.hover(Some(0), 100);
    tip.tick(100 + TIP_DELAY_MS);
    assert!(tip.is_shown());
    tip.hide();
    assert!(!tip.is_shown(), "菜单弹出的那一帧提示必须已经不在了");
    // 收起之后同一个标签要重新计时（不能立刻又弹出来）。
    tip.hover(Some(0), 5_000);
    assert_eq!(tip.visible(), None);
    assert_eq!(tip.delay_left(5_000), Some(TIP_DELAY_MS));
}

#[test]
fn the_tip_text_falls_back_to_an_untitled_name_and_marks_state() {
    // 有路径：显示完整路径，无标记时**不带**分隔符。
    assert_eq!(
        tip_text(&facts(Some(r"F:\srcs\ProjectDocs\README.md"), false)),
        r"F:\srcs\ProjectDocs\README.md"
    );
    // 无标题：`未命名 N`。
    let mut untitled = facts(None, false);
    untitled.untitled_ordinal = 3;
    assert_eq!(tip_text(&untitled), "未命名 3");
    // 标记顺序固定：已置顶 · 只读 · 未保存。
    let marked = TabFacts {
        title: "a.txt",
        path: Some("a.txt"),
        untitled_ordinal: 1,
        dirty: true,
        readonly: true,
        pinned: true,
    };
    assert_eq!(
        tip_text(&marked),
        "a.txt — 已置顶 · 只读 · 未保存",
        "标记顺序必须固定（两次悬停之间文字不能变）"
    );
    // 空路径当无标题处理（不画出「 — 」这种只有分隔符的怪行）。
    let mut empty = facts(Some(""), false);
    empty.untitled_ordinal = 2;
    assert_eq!(tip_text(&empty), "未命名 2");
}

#[test]
fn the_tip_text_is_bounded_and_drops_control_characters() {
    // 换行 / 制表 → 空格（单行 DrawTextW 不能收到控制字符）。
    assert_eq!(sane_line("a\nb\tc"), "a b c");
    assert_eq!(sane_line("   "), "（空路径）");
    // 长路径保留**尾部**（用户找的是文件名）。
    let long = format!("{}{}", "x".repeat(TIP_MAX_CHARS * 2), r"\tail.txt");
    let sane = sane_line(&long);
    assert!(
        sane.chars().count() <= TIP_MAX_CHARS,
        "提示行必须夹到上限内：{} 个字符",
        sane.chars().count()
    );
    assert!(sane.starts_with('…'), "截断要留下前导省略号：{sane}");
    assert!(sane.ends_with(r"\tail.txt"), "必须保留尾部：{sane}");
    // 边界：正好在上界上的串**不**截断。
    let exact = "y".repeat(TIP_MAX_CHARS);
    assert_eq!(sane_line(&exact), exact);
}

#[test]
fn the_tip_box_stays_inside_the_client_and_below_the_tab() {
    let client = Rect {
        left: 0,
        top: 0,
        right: 200,
        bottom: 120,
    };
    // 正常情形：提示贴在标签下缘，不压标签本身。
    let anchor = TabRect {
        left: 10,
        top: 0,
        right: 90,
        bottom: 26,
    };
    let tip = tip_rect(anchor, 100, client, 1.0);
    assert_eq!(tip.top, anchor.bottom, "提示从标签下缘开始（不盖住标签）");
    assert_eq!(tip.left, 10);
    assert_eq!(
        tip.right,
        anchor.left + 100 + 2 * TIP_PAD,
        "左右各留一个内边距"
    );
    assert!(tip.bottom > tip.top);
    assert!(tip.right <= client.right);
    // 靠近右缘：右缘夹进客户区。
    let right = TabRect {
        left: 150,
        top: 0,
        right: 210,
        bottom: 26,
    };
    let tip = tip_rect(right, 120, client, 1.0);
    assert_eq!(tip.right, client.right, "提示不能跑出客户区右缘");
    assert!(tip.left >= client.left);
    // 文本宽度为 0（没有字）：不画。
    assert_eq!(tip_rect(anchor, 0, client, 1.0).width(), 0);
}

// ── 批量关闭 ─────────────────────────────────────────────────────────────

#[test]
fn close_other_selects_everything_but_the_active_tab() {
    let strip = [0usize, 1, 2, 3];
    let plan = close_plan(&strip, 1, Scope::Others);
    assert!(plan.enabled);
    assert_eq!(plan.targets, vec![0, 2, 3], "「关闭其他」不能包含活动标签");
    assert!(plan.reason.is_none());
    // 只剩一个标签时「关闭其他」没有对象。
    let alone = close_plan(&[0], 0, Scope::Others);
    assert!(!alone.enabled);
    assert_eq!(alone.reason, Some("没有其它标签可关"));
}

#[test]
fn close_left_and_right_only_touch_their_own_side() {
    let strip = [0usize, 1, 2, 3, 4];
    assert_eq!(close_plan(&strip, 2, Scope::Left).targets, vec![0, 1]);
    assert_eq!(close_plan(&strip, 2, Scope::Right).targets, vec![3, 4]);
    // 活动标签在最左：左侧没有东西。
    let left_empty = close_plan(&strip, 0, Scope::Left);
    assert!(!left_empty.enabled);
    assert_eq!(left_empty.reason, Some("左边没有标签"));
    // 活动标签在最右：右侧没有东西。
    let right_empty = close_plan(&strip, 4, Scope::Right);
    assert!(!right_empty.enabled);
    assert_eq!(right_empty.reason, Some("右边没有标签"));
    // 活动标签不在这个视图里：什么都不关（也别说「没有标签」）。
    let missing = close_plan(&strip, 9, Scope::Others);
    assert!(!missing.enabled);
    assert!(missing.targets.is_empty());
    assert!(missing.reason.is_some());
}

#[test]
fn a_scope_with_nothing_to_close_is_disabled_with_a_reason() {
    for scope in Scope::ALL {
        let plan = close_plan(&[7], 7, scope);
        assert!(!plan.enabled, "{scope:?} 没有对象时必须禁用");
        assert!(plan.targets.is_empty(), "禁用的计划不能带目标");
        assert_eq!(plan.reason, Some(scope.empty_reason()));
        // 原因必须是人话（菜单行上画的就是它）。
        assert!(!scope.empty_reason().is_empty());
        assert!(!scope.label().is_empty());
    }
}

#[test]
fn a_split_view_only_closes_its_own_strip() {
    // 分屏：B 里有文档 1 与 3，A 里是其余（0、2、4）。活动在 B 的 3。
    let strip_b = [1usize, 3];
    let plan = close_plan(&strip_b, 3, Scope::Others);
    assert_eq!(plan.targets, vec![1], "只关 B 里的其它标签，A 一个都不动");
    assert!(
        !plan.targets.contains(&0) && !plan.targets.contains(&2) && !plan.targets.contains(&4),
        "A 的标签不能被卷进来"
    );
    // A 的视图（活动在 2）看自己的表：关掉的是 0 与 4，B 的 1、3 不动。
    let strip_a = [0usize, 2, 4];
    assert_eq!(close_plan(&strip_a, 2, Scope::Others).targets, vec![0, 4]);
}

#[test]
fn closing_right_to_left_keeps_indices_valid() {
    let strip = [0usize, 1, 2, 3, 4];
    let mut plan = close_plan(&strip, 2, Scope::Left);
    plan.targets.dedup();
    let mut docs: Vec<usize> = strip.to_vec();
    let want = plan.targets.clone();
    for index in batch_order(&plan.targets) {
        assert!(index < docs.len(), "下标越界：{index}");
        let removed = docs.remove(index);
        assert!(
            want.contains(&removed),
            "降序关闭时第 {index} 个必须还是想关的那一个，实际移除了 {removed}"
        );
    }
    assert_eq!(docs, vec![2, 3, 4], "剩下的必须正好是活动标签与右边的");
    // 升序会立刻错位：这是这条测试存在的理由（红法）。
    let mut wrong: Vec<usize> = strip.to_vec();
    let mut removed = Vec::new();
    for index in plan.targets.iter().copied() {
        removed.push(wrong.remove(index));
    }
    assert_ne!(
        removed, want,
        "如果升序也能关对，这条测试就测不到东西了"
    );
}

#[test]
fn landing_after_a_batch_close_prefers_the_surviving_active_tab() {
    let strip = [0usize, 1, 2, 3];
    // 「关闭其他」：活动标签活着 → 落回它自己。
    let others = close_plan(&strip, 2, Scope::Others);
    assert_eq!(landing_after_close(&strip, 2, &others.targets), Some(2));
    // 活动标签自己也被关（理论上不该发生，但规则要定义）：落右边第一个活着的。
    assert_eq!(landing_after_close(&strip, 1, &[1, 2]), Some(3));
    // 右邻都关了 → 往左落。
    assert_eq!(landing_after_close(&strip, 2, &[2, 3]), Some(1));
    // 全关光 → None。
    assert_eq!(landing_after_close(&[0], 0, &[0]), None);
}

#[test]
fn dirty_targets_follow_the_closing_order() {
    let dirty = [true, false, true, false];
    assert_eq!(
        dirty_targets(&[0, 1, 2, 3], &dirty),
        vec![2, 0],
        "脏目标按降序给（与真的关闭顺序一致）"
    );
    assert!(dirty_targets(&[], &dirty).is_empty());
    // 越界的 `dirty` 长度按「干净」处理（不 panic、也不悄悄关掉）。
    assert_eq!(dirty_targets(&[9], &dirty), Vec::<usize>::new());
}

// ── 重新打开 ─────────────────────────────────────────────────────────────

#[test]
fn the_reopen_stack_is_lifo_and_bounded() {
    let mut stack = Reopen::new();
    assert!(stack.pop().is_none());
    assert!(stack.is_empty());
    for i in 0..(REOPEN_LIMIT + 5) {
        stack.push(ClosedTab {
            path: format!("f{i}.txt"),
            ..ClosedTab::default()
        });
    }
    assert_eq!(stack.len(), REOPEN_LIMIT, "栈必须有上界");
    assert_eq!(stack.cap(), REOPEN_LIMIT);
    assert_eq!(stack.dropped(), 5, "撞界丢掉的条数要能看见");
    // LIFO：最近关闭的先回来。
    assert_eq!(stack.pop().unwrap().path, format!("f{}.txt", REOPEN_LIMIT + 4));
    assert_eq!(stack.pop().unwrap().path, format!("f{}.txt", REOPEN_LIMIT + 3));
    // 空路径不占位（无标题缓冲不进重开栈的判据在 app，但纯层也不收）。
    stack.push(ClosedTab::default());
    assert_eq!(stack.len(), REOPEN_LIMIT - 2);
    stack.clear();
    assert!(stack.is_empty());
}

// ── pin ──────────────────────────────────────────────────────────────────

#[test]
fn only_pinned_tabs_are_compressed_and_they_come_first() {
    // 宽度：置顶标签被压到 PIN_TAB_WIDTH，未置顶保持原格；总量不会变大。
    assert_eq!(slot_width(200, true), PIN_TAB_WIDTH);
    assert_eq!(slot_width(200, false), 200);
    assert_eq!(slot_width(60, true), 60, "已经很窄时不再额外压");
    assert_eq!(slot_width(0, false), 0);
    // 稳定分区：置顶的排前面，同类之间保持原顺序。
    let order = [3usize, 0, 2, 1];
    let pinned = [false, true, false, true];
    assert_eq!(
        pinned_first(&order, &pinned),
        vec![0, 1, 3, 2],
        "置顶的（0、1）+ 其余的按原顺序（3、2）"
    );
    // 没有置顶时逐字相同（F1 之前的标签栏行为）。
    let none = [false; 4];
    assert_eq!(pinned_first(&order, &none), order.to_vec());
    // 置顶目标位置：置顶 → 已有置顶之后；取消置顶 → 全部置顶之后。
    let flags = [true, true, false, false];
    assert_eq!(pin_destination(&flags, 2, true), 2, "第三个置顶排在两个之后");
    assert_eq!(pin_destination(&flags, 3, true), 2);
    assert_eq!(pin_destination(&flags, 0, false), 1, "取消置顶落到两个之外");
    assert_eq!(pin_destination(&flags, 1, false), 1);
    // 越界原样返回（调用方自己判合法性）。
    assert_eq!(pin_destination(&flags, 9, true), 9);
}

#[test]
fn a_pin_marker_needs_a_real_rect_and_never_overlaps_the_title() {
    let slot = TabRect {
        left: 20,
        top: 0,
        right: 120,
        bottom: 26,
    };
    let mark = pin_mark_rect(slot, 1.0);
    assert!(mark.width() >= 1, "置顶标记必须有一条真的竖条");
    assert!(mark.left >= slot.left && mark.right <= slot.right);
    assert!(mark.top > slot.top && mark.bottom < slot.bottom, "竖条上下留白");
    // 标题起点在竖条右侧，绝不重叠。
    let text_left = slot.left + 6;
    let left = title_left(slot, text_left, true, 1.0);
    assert!(left >= mark.right, "标题不能压在竖条上：{left} < {}", mark.right);
    // 未置顶：原样返回（没有置顶标签的标签栏逐字节不变）。
    assert_eq!(title_left(slot, text_left, false, 1.0), text_left);
    // 窄到放不下竖条：不硬塞，返回空矩形。
    let narrow = TabRect {
        left: 0,
        top: 0,
        right: 1,
        bottom: 26,
    };
    assert_eq!(pin_mark_rect(narrow, 1.0).width(), 0);
    assert_eq!(title_left(narrow, 0, true, 1.0), 0, "放不下标记时标题不缩进");
}
