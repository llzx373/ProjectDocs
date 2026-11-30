//! 关窗决策的验收测试（**纯逻辑**，不碰 `HWND` / GDI / 文件系统）。
//!
//! # 为什么这一层必须能被单测
//!
//! 需求原文：「`WM_CLOSE` 的三个分支（有 dirty 未保存 / 无 dirty 直接退 / 保存失败
//! 不退出）用纯逻辑函数测（把「该弹什么、该做什么」抽成一个可测的 `CloseDecision`
//! 函数，不要直接测 Win32）」。
//!
//! 所以 `close.rs` 里没有一行 Win32：输入是一个 `CloseContext`，输出是一个 `Action`。
//! 下面每一条测试都对应一个**用户会真实遇到**的场面。

use super::*;

/// 一个「干净的普通文档」上下文，逐条测试只改它关心的一两个字段。
fn ctx() -> CloseContext {
    CloseContext {
        dirty: false,
        saving: false,
        asking: false,
        has_doc: true,
        force_quit: false,
    }
}

// ── ① 无 dirty：直接退 ────────────────────────────────────────────────────

#[test]
fn clean_document_quits_without_asking() {
    // 用户什么都没改就关窗：不该看到任何弹窗（这是最常见的路径，也是最短的一条）。
    assert_eq!(decide(&ctx()), Action::Quit { backup: false });
}

#[test]
fn clean_document_does_not_write_a_backup() {
    // 没有改动 → 备份里只会是一份与磁盘相同的内容。写它既浪费时间又制造噪音
    // （下次打开还会提示「发现备份」—— 而用户根本没丢东西）。
    let a = decide(&ctx());
    assert_eq!(a, Action::Quit { backup: false });
}

#[test]
fn no_document_quits_even_if_something_went_wrong() {
    // 打开失败（路径不存在）时窗口仍然显示。此时「dirty」理论上恒为 false，
    // 但即使有人把它设成 true，也不该问用户「要保存吗」—— 没有文档可保存。
    let c = CloseContext {
        dirty: true,
        has_doc: false,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::Quit { backup: false });
}

// ── ② 有 dirty：弹确认 ────────────────────────────────────────────────────

#[test]
fn dirty_document_asks_before_quitting() {
    let c = CloseContext {
        dirty: true,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::Ask, "有未保存改动时必须先问");
}

#[test]
fn a_second_close_while_asking_is_ignored() {
    // 「点关闭 → 弹面板 → 再点关闭」：第二条必须是 no-op。
    //
    // 若它也变成 `Ask`，邮箱里会排两条「请确认」，用户按一次 `S` 只消费一条 ——
    // 面板消失、窗口还在，用户以为「保存并退出了」。
    let once = CloseContext {
        dirty: true,
        ..ctx()
    };
    assert_eq!(decide(&once), Action::Ask);
    let twice = CloseContext {
        asking: true,
        ..once
    };
    assert_eq!(
        decide(&twice),
        Action::Ignore,
        "面板开着时再按关闭键不得再排一条 Ask"
    );
}

// ── ③ 保存失败不退出 ──────────────────────────────────────────────────────

#[test]
fn a_failed_save_keeps_the_window_open() {
    // 需求原文：「保存失败时**不能**退出，回到文档并报错」。
    assert_eq!(
        decide_after_save(false, false, false),
        AfterSave::Stay,
        "保存失败必须留在文档里"
    );
    // 取消也是「没保存成功」：一样不能退（用户按了 Esc 要的是「别保存了」，
    // 不是一个「那就丢掉吧」的隐含同意）。
    assert_eq!(decide_after_save(false, true, false), AfterSave::Stay);
    assert_eq!(
        decide_after_save(true, true, false),
        AfterSave::Stay,
        "被取消的保存即使报成功也不能退"
    );
}

#[test]
fn a_successful_save_quits_only_if_nothing_was_typed_meanwhile() {
    // 保存写的是**快照那一刻**的内容。期间又敲了字 → 磁盘比屏幕旧 → 不能退。
    assert_eq!(decide_after_save(true, false, false), AfterSave::Quit);
    assert_eq!(
        decide_after_save(true, false, true),
        AfterSave::Stay,
        "保存期间有新输入 → 退出就是丢那些字"
    );
}

#[test]
fn save_and_quit_asks_the_saver_first() {
    // 「S 保存并退出」只表示**请求保存**；真正退不退由 `decide_after_save` 定。
    // 把它写成 `Quit` 就是「保存失败也退出」—— 需求明确禁止。
    let c = CloseContext {
        dirty: true,
        ..ctx()
    };
    assert_eq!(resolve(CloseChoice::SaveAndQuit, &c), Action::SaveThenQuit);
}

#[test]
fn discard_and_quit_still_writes_a_recovery_backup() {
    // NFR-2.1：「崩溃不丢数据」。选「不保存退出」正是**最需要**备份的时刻 ——
    // 用户明确说了不要写回文件，但那不等于他愿意丢内容。
    let c = CloseContext {
        dirty: true,
        ..ctx()
    };
    assert_eq!(
        resolve(CloseChoice::DiscardAndQuit, &c),
        Action::Quit { backup: true }
    );
}

#[test]
fn cancel_returns_to_the_document() {
    let c = CloseContext {
        dirty: true,
        ..ctx()
    };
    assert_eq!(resolve(CloseChoice::Cancel, &c), Action::Ignore);
    // 「取消」也不写备份：用户还要继续编辑，此时写一份与屏幕相同的备份只会
    // 让下次打开看到一条无意义的「发现备份」。
    assert_ne!(resolve(CloseChoice::Cancel, &c), Action::Quit { backup: true });
}

#[test]
fn save_and_quit_without_a_document_degrades_to_quit() {
    // 打开失败时面板不该出现（`decide` 已经直接 Quit），但 `resolve` 也要自洽：
    // 没有文档就没有可保存的东西，别去起一个必然失败的保存线程。
    let c = CloseContext {
        dirty: true,
        has_doc: false,
        ..ctx()
    };
    assert_eq!(
        resolve(CloseChoice::SaveAndQuit, &c),
        Action::Quit { backup: false }
    );
}

// ── ④ 保存进行中的关窗 ────────────────────────────────────────────────────

#[test]
fn closing_while_a_save_is_running_finishes_it_then_quits() {
    // 需求原文：「保存进行中关闭 → 等它完成（显示进度），或提供『取消保存并退出』」。
    //
    // 选的是「等它完成」：保存已经在跑，取消它再退出等于让用户白等一次并且
    // 丢掉那次保存的成果。面板里仍有 `Esc 取消` —— 那是「取消关窗」，不是
    // 「取消保存」（后者在状态栏里写着「保存中…（Esc 取消）」）。
    let c = CloseContext {
        dirty: true,
        saving: true,
        ..ctx()
    };
    assert_eq!(
        decide(&c),
        Action::SaveThenQuit,
        "保存进行中关窗：挂在那个保存上，别弹第二个面板"
    );
}

#[test]
fn closing_while_saving_a_clean_document_still_waits() {
    // 边界：`dirty == false` 但保存正在跑（用户在保存期间撤销回到保存点）。
    // 此时不能直接退：`SaveJob` 的 `Drop` 会取消并 join，那就把文件写了一半。
    let c = CloseContext {
        dirty: false,
        saving: true,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::SaveThenQuit);
}

// ── ⑤ 跳过确认的开关 ──────────────────────────────────────────────────────

#[test]
fn force_quit_skips_the_prompt_but_keeps_the_backup() {
    // `--quit-without-save`：脚本与基准要的是「不要卡在对话框上」，
    // **不是**「丢掉我的数据」。所以它不问，但照样写备份。
    let c = CloseContext {
        dirty: true,
        force_quit: true,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::Quit { backup: true });
    // 不 dirty 时连备份都不用写。
    let c = CloseContext {
        force_quit: true,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::Quit { backup: false });
}

#[test]
fn force_quit_does_not_override_an_open_panel() {
    // 面板已经开着说明用户正在**回答**那个问题；`--quit-without-save` 是启动时的
    // 一次性开关，它不该在用户回答到一半时把窗口关掉。
    let c = CloseContext {
        dirty: true,
        force_quit: true,
        asking: true,
        ..ctx()
    };
    assert_eq!(decide(&c), Action::Ignore);
}

// ── 对话框本身的文案、按钮与键位（P6 重做：从提示条改成对话框）────────────

#[test]
fn the_dialog_offers_three_buttons_with_their_accels() {
    // 需求原文的三个选项，缺一不可；顺序也钉住（截图脚本与像素测试按这些字找按钮）。
    let labels: Vec<&str> = BUTTONS.iter().map(|b| b.label).collect();
    assert_eq!(labels, vec!["保存", "放弃修改", "取消"]);
    let choices: Vec<CloseChoice> = BUTTONS.iter().map(|b| b.choice).collect();
    assert_eq!(
        choices,
        vec![
            CloseChoice::SaveAndQuit,
            CloseChoice::DiscardAndQuit,
            CloseChoice::Cancel
        ]
    );
    // 每个按钮都印着它的加速键（三个按钮三条不同的路）。
    let accels: Vec<&str> = BUTTONS.iter().map(|b| b.accel).collect();
    assert_eq!(accels, vec!["S", "N", "Esc"]);
}

#[test]
fn the_dialog_says_which_file_and_what_the_question_is() {
    let text = message("report.txt");
    assert!(text.contains("report.txt"), "对话框要说明是哪个文件：{text}");
    assert!(text.contains("未保存"), "{text}");
    // 标题是一个固定的短句（画在卡片顶部，不随文件变化）。
    assert!(TITLE.contains("未保存"));
    // 说明行足够短：卡片宽 460 逻辑像素、一行放得下 24 个汉字左右。
    assert!(text.chars().count() < 40, "这是一行说明，不是一段话：{text}");
}

#[test]
fn the_dialog_message_is_deterministic() {
    // 同一个输入必须得到同一个字符串：截图比对与 grep 都依赖这一点。
    assert_eq!(message("a.txt"), message("a.txt"));
    assert_ne!(message("a.txt"), message("b.txt"));
}

#[test]
fn a_new_dialog_puts_the_focus_on_save() {
    // 焦点默认在「保存」：用户按下关闭键时的意图就是「存完了关」，
    // 而 `Enter` 必须打到那个最常见的答案上。
    let d = Dialog::new("a.txt");
    assert_eq!(d.focus, 0);
    assert_eq!(d.focused(), CloseChoice::SaveAndQuit);
    assert_eq!(d.hover, None);
}

#[test]
fn focus_walks_the_three_buttons_and_wraps() {
    let mut d = Dialog::new("a.txt");
    d.move_focus(1);
    assert_eq!(d.focused(), CloseChoice::DiscardAndQuit);
    d.move_focus(1);
    assert_eq!(d.focused(), CloseChoice::Cancel);
    // 循环：最后一个再往右回到第一个（不能让焦点"走丢"）。
    d.move_focus(1);
    assert_eq!(d.focused(), CloseChoice::SaveAndQuit);
    // 反方向同理。
    d.move_focus(-1);
    assert_eq!(d.focused(), CloseChoice::Cancel);
    assert_eq!(step_focus(0, -1), 2);
    assert_eq!(step_focus(2, 1), 0);
}

#[test]
fn keys_map_to_the_right_choice_in_both_cases() {
    assert_eq!(CloseChoice::from_key('s'), Some(CloseChoice::SaveAndQuit));
    assert_eq!(CloseChoice::from_key('S'), Some(CloseChoice::SaveAndQuit));
    assert_eq!(CloseChoice::from_key('n'), Some(CloseChoice::DiscardAndQuit));
    assert_eq!(CloseChoice::from_key('N'), Some(CloseChoice::DiscardAndQuit));
    // 别的键**不**是选择：打错字不该把用户的文档丢掉。
    for ch in ['y', 'q', '1', ' ', '\u{1b}'] {
        assert_eq!(CloseChoice::from_key(ch), None, "{ch:?} 不该是确认");
    }
}

// ── 几何：卡片居中、按钮在卡片里、命中与绘制同源 ────────────────────────────

/// 一块 1024×600 的正文区（客户区坐标）。
fn body() -> crate::chrome::Rect {
    crate::chrome::Rect {
        left: 0,
        top: 40,
        right: 1024,
        bottom: 600,
    }
}

#[test]
fn the_card_is_centred_in_the_body_area() {
    let l = layout(body(), 1.0);
    let b = body();
    // 水平居中：左右留白相等（允许 1 px 的整数除法误差）。
    let left_gap = l.panel.left - b.left;
    let right_gap = b.right - l.panel.right;
    assert!(
        (left_gap - right_gap).abs() <= 1,
        "卡片必须水平居中：left_gap={left_gap} right_gap={right_gap}"
    );
    // 垂直也居中（对话框"浮在正文区中间"，而不是贴在顶部 —— 那正是用户
    // 抱怨的旧行为）。
    let top_gap = l.panel.top - b.top;
    let bottom_gap = b.bottom - l.panel.bottom;
    assert!(
        (top_gap - bottom_gap).abs() <= 1,
        "卡片必须垂直居中：top_gap={top_gap} bottom_gap={bottom_gap}"
    );
    // 卡片不超出正文区。
    assert!(l.panel.left >= b.left && l.panel.right <= b.right);
    assert!(l.panel.top >= b.top && l.panel.bottom <= b.bottom);
}

#[test]
fn the_three_buttons_sit_inside_the_card_on_one_row() {
    let l = layout(body(), 1.0);
    for (choice, r) in l.buttons {
        assert!(
            r.left >= l.panel.left && r.right <= l.panel.right,
            "{choice:?} 的按钮跑出卡片了：{r:?} vs {:?}",
            l.panel
        );
        assert!(r.top >= l.panel.top && r.bottom <= l.panel.bottom);
        assert!(r.width() > 0 && r.height() > 0);
    }
    // 三个按钮同一行、从左到右依次是 保存 / 放弃修改 / 取消，互不重叠。
    let tops: Vec<i32> = l.buttons.iter().map(|(_, r)| r.top).collect();
    assert!(tops.iter().all(|t| *t == tops[0]), "三个按钮必须同一行");
    for w in l.buttons.windows(2) {
        assert!(w[0].1.right <= w[1].1.left, "按钮之间不能重叠");
    }
    // 按钮行在说明行**下面**（标题 → 说明 → 按钮，从上到下）。
    assert!(l.title.bottom <= l.message.top);
    assert!(l.message.bottom <= l.buttons[0].1.top);
}

#[test]
fn clicking_a_button_hits_exactly_that_button() {
    let l = layout(body(), 1.0);
    for (choice, r) in l.buttons {
        // 按钮正中必中它自己。
        let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        assert_eq!(l.hit(x, y), Some(choice), "{choice:?} 的正中必须命中它");
        assert_eq!(l.hit(r.left, r.top), Some(choice), "左上角（闭区间）也命中");
        // 右缘/下缘是开区间：那一个像素属于下一块（或者什么都不属于）。
        assert_ne!(l.hit(r.right, r.top), Some(choice));
        assert_ne!(l.hit(r.left, r.bottom), Some(choice));
    }
    // 卡片空白处与卡片外面都不命中任何按钮（点空白不取消 —— 见 `Layout::hit`）。
    assert_eq!(l.hit(l.title.left, l.title.top), None);
    assert_eq!(l.hit(0, 0), None);
}

#[test]
fn the_layout_follows_the_dpi_scale() {
    let small = layout(body(), 1.0);
    let big = layout(body(), 2.0);
    assert!(
        big.panel.height() > small.panel.height(),
        "2 倍缩放下卡片必须更高（字与按钮都跟着放大）"
    );
    assert!(big.panel.width() >= small.panel.width());
    // 仍然居中，且仍在正文区里（高 DPI 不是"跑出屏幕"的理由）。
    let b = body();
    assert!(big.panel.left >= b.left && big.panel.right <= b.right);
    assert!(big.panel.top >= b.top && big.panel.bottom <= b.bottom);
}

#[test]
fn a_tiny_body_area_still_produces_a_usable_layout() {
    // 窗口被拖到极窄/极矮：卡片可以比最小宽度还窄，但**不能**出现负坐标、
    // 也不能让按钮互相重叠（那会让"点到了哪个"变成一次猜测）。
    let tiny = crate::chrome::Rect {
        left: 0,
        top: 0,
        right: 120,
        bottom: 90,
    };
    let l = layout(tiny, 1.0);
    assert!(l.panel.width() >= 0 && l.panel.height() >= 0);
    for (_, r) in l.buttons {
        assert!(r.width() >= 0);
        assert!(r.left >= l.panel.left);
    }
}

#[test]
fn a_dialog_created_empty_has_no_hit_area() {
    // 还没画过（`layout` 是默认值）时，命中测试必须返回 `None` —— 否则
    // 「对话框还没上屏，点一下就命中了一个看不见的按钮」。
    let d = Dialog::new("a.txt");
    assert!(d.layout.is_empty());
    assert_eq!(d.hit(100, 100), None);
}

#[test]
fn the_geometry_targets_a_wide_enough_card_for_the_message() {
    // 卡片的目标宽度（460 逻辑像素）要能装下标题 + 说明 + 三个按钮，
    // 而最小宽度不小于三个按钮的最小宽度之和 —— 否则"最小宽度"这个词没有意义。
    assert!(WIDTH > MIN_WIDTH);
    assert!(MIN_WIDTH >= BUTTON_MIN_W * 3);
    assert!(WIDTH >= BUTTON_MIN_W * 3);
}
