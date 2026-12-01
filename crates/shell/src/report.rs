//! 诊断输出：人读的多行报告 / 机器读的一行 JSON（R8，SPEC §9.2 / FR-7.4）。
//!
//! # 为什么单独一个模块
//!
//! 「输出」与「解析」的失败模式完全不同（见 `cli.rs` 的开头）：解析面对任意用户输入；
//! 输出必须遵守「启动路径上不多做一次分配」的约束，而且 `--json` 让**同一份**测量
//! 有两种序列化方式。把两条序列化路径放在一起，才能保证它们报的是**同一组字段值** ——
//! 分成两处写，迟早会出现「人读的报告说 232 µs、JSON 说 0」这种自相矛盾。
//!
//! # JSON 的口径
//!
//! - **一行**：脚本可以直接 `ConvertFrom-Json` / `jq -r` 整个 stdout，不必先拼多行。
//! - **字段名与 `benches/*` 对齐**（`map_us` / `first_screen_layout_us` / `t1_us` …）：
//!   同一个指标在编辑器与基准里叫同一个名字，读者才不需要维护两套名词表。
//! - **没有 null**：缺失的量要么是 0，要么是空字符串 —— 这让消费方不必处理三种形态
//!   （缺键 / null / 值）。
//! - `ok` / `error` 是唯一表达成败的字段；`exit_code` 就是进程最终会返回的那个数，
//!   所以「读不到字段就猜退出码」这件事根本不需要做。
//!
//! # 一个 JSON 字符串字段的转义
//!
//! 路径里会有 `\`（Windows）、`"`、以及任意 UTF-8。手写转义而不是引 serde：
//! 本 crate 至今零序列化依赖，为了 5 个字段引一个依赖树不值得，而且 JSON 字符串转义
//! 的规则只有六条（`\"` `\\` `\n` `\r` `\t` 与 `\u00XX` 控制符）。

use std::fmt::Write as _;

/// 打开路径的测量结果（与 [`crate::app::WindowRun`] 无关的那部分）。
#[derive(Debug, Clone, Default)]
pub struct OpenMetrics {
    /// 文件字节数（`Document::len()`）。
    pub file_bytes: u64,
    /// 映射耗时（µs，`map_open` 的 elapsed）。
    pub map_us: u64,
    /// 首屏扫描耗时（µs，`doc_ready → first_screen_scan`）。
    pub first_screen_scan_us: u64,
    /// 一致性判定耗时（µs，`first_screen_scan → conformance`）。
    pub conformance_us: u64,
    /// 首屏切分 + 布局耗时（µs，`conformance → first_screen_layout`）。
    pub layout_us: u64,
    /// 打开 + 首屏的总耗时（µs，`first_screen_scan` 的 elapsed 与 layout 之和的口径，
    /// 即 `first_screen_layout` 的 elapsed）。
    pub total_us: u64,
    /// 首屏读了多少字节（≤ 64 KiB）。
    pub read_bytes: u32,
    /// 首屏排了多少行。
    pub rows: usize,
    /// 首屏切出多少行。
    pub scanned_lines: u64,
    /// 档位（`full` / `viewport` / `structural` / `plain`）。
    pub tier: &'static str,
    /// 编码名（`UTF-8` / `UTF-16 LE` …）；判定失败时为空。
    pub encoding: String,
    /// 换行符（`LF` / `CRLF` / `CR` / `混合（LF 主导）`）；判定失败时为空。
    pub eol: String,
    /// 语言（`Markdown` / `Rust` …）；判定失败时为空或 `纯文本`。
    pub language: String,
    /// 首屏里有没有超长行（SPEC §8.3）。
    pub has_long_line: bool,
}

/// 窗口路径的时间线（`--startuptime` 的全部内容）。
///
/// 不实现 `Copy`（只有 `Clone`）：`t3_us` 与 `input_ready_present` 在 T3 打点**之后**
/// 由 `main::backfill_t3` 回填，回填走的是 `&mut`。`Copy` 会让「回填到了副本上」
/// 静默成立 —— 那正是这次修的 bug 的同一种形态（取值得太早）。见 `main::backfill_t3`。
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    /// `main` → `ShowWindow` 返回（µs）。
    pub window_shown_us: u64,
    /// `main` → 首帧绘制完成（µs）。
    pub first_paint_us: u64,
    /// `main` → 首帧提交（`DwmFlush`，µs）—— **T1**。
    pub t1_us: u64,
    /// **T3**：`main` → 已到达消息循环之前、四条判据全部成立（µs）—— 冷启动到「可输入」。
    ///
    /// `0` = **没测到**（T3 打点只在 `--quit-after-first-frame` 之后才有机会发生，
    /// 那条路径在打点前就退了）。**别拿 0 当「T3 是 0 µs」**：先看
    /// [`Timeline::input_ready_present`]（JSON 里是 `t3_measured`），只有它为 `true`
    /// 时这个数字才是测量值。口径见 `main::TRACE_INPUT_READY`。
    pub t3_us: u64,
    /// `input_ready` 那条标记到底打上了没有 —— 即 T3 **测了**没有。
    ///
    /// 存在的理由是「0」有歧义：`t3_us: 0` 既可能是「没测」（`--quit-after-first-frame`），
    /// 也可能是「真的花了 0 µs」（理论上不可能，但消费者没义务知道这一点）。
    /// 在补这个字段之前，`--json` 的消费者只能去 `marks` 里翻 `input_ready` 在不在
    /// —— 而那要求同时带上 `--startuptime`，且要解析一个「可能为空」的对象。
    /// 一个显式布尔把这条判据从「推断」变成「读」。
    pub input_ready_present: bool,
    /// `DwmFlush` 是否成功（`false` = 合成器不可用，数字仍有效但无法确认上屏）。
    pub committed: bool,
    /// 分层顺序（`eager` / `lazy`）。
    pub layer: &'static str,
    /// 首帧真的画了（状态栏与正文本都被 GDI 接受）。
    pub painted: bool,
}

/// 一次运行的全部诊断事实。
#[derive(Debug, Clone, Default)]
pub struct RunMetrics {
    /// 打开路径。
    pub path: String,
    /// 打开结果；失败时 `error` 非空、其余字段为缺省值。
    pub open: OpenMetrics,
    /// 窗口时间线；短路径（`--version` / `--json` + 无窗口）时为 `None`。
    pub timeline: Option<Timeline>,
    /// 索引状态：`disabled` / `ready` / `building` / `failed`。
    pub index: &'static str,
    /// 后台索引耗时（µs）；未建成时为 0。
    pub index_us: u64,
    /// 定位结果（`--goto-line` / `文件:行:列` 真的跳到了哪一行，1 基）。
    pub located_line: Option<u64>,
    /// 实际定位到的显示列（1 基；未定位时为 None）。
    pub located_column: Option<u64>,
    /// 失败原因（`None` = 成功）。
    pub error: Option<String>,
}

impl RunMetrics {
    /// 进程最终会返回的退出码（与 `main` 的分支一一对应）。
    pub fn exit_code(&self) -> u8 {
        if self.error.is_some() {
            1
        } else {
            0
        }
    }
}

/// 一行 JSON（**不含换行**）。
pub fn json_line(m: &RunMetrics) -> String {
    let mut s = String::with_capacity(512);
    let _ = write!(
        s,
        "{{\"probe\":\"editor\",\"ok\":{},\"exit_code\":{},\"path\":\"{}\"",
        m.error.is_none(),
        m.exit_code(),
        escape(&m.path),
    );
    if let Some(err) = &m.error {
        let _ = write!(s, ",\"error\":\"{}\"", escape(err));
    }
    let o = &m.open;
    let _ = write!(
        s,
        concat!(
            ",\"file_bytes\":{},\"map_us\":{},\"first_screen_scan_us\":{},",
            "\"conformance_us\":{},\"first_screen_layout_us\":{},\"total_us\":{},",
            "\"read_bytes\":{},\"rows\":{},\"scanned_lines\":{},",
            "\"tier\":\"{}\",\"encoding\":\"{}\",\"eol\":\"{}\",\"language\":\"{}\",",
            "\"has_long_line\":{}"
        ),
        o.file_bytes,
        o.map_us,
        o.first_screen_scan_us,
        o.conformance_us,
        o.layout_us,
        o.total_us,
        o.read_bytes,
        o.rows,
        o.scanned_lines,
        escape(o.tier),
        escape(&o.encoding),
        escape(&o.eol),
        escape(&o.language),
        o.has_long_line,
    );
    match &m.timeline {
        Some(t) => {
            let _ = write!(
                s,
                concat!(
                    ",\"window\":true,\"layer\":\"{}\",\"window_shown_us\":{},",
                    "\"first_paint_us\":{},\"t1_us\":{},\"t3_us\":{},\"t3_measured\":{},",
                    "\"committed\":{},\"painted\":{}"
                ),
                escape(t.layer),
                t.window_shown_us,
                t.first_paint_us,
                t.t1_us,
                t.t3_us,
                t.input_ready_present,
                t.committed,
                t.painted,
            );
        }
        None => {
            let _ = s.write_str(",\"window\":false");
        }
    }
    let _ = write!(
        s,
        ",\"index\":\"{}\",\"index_us\":{}",
        escape(m.index),
        m.index_us
    );
    match m.located_line {
        Some(n) => {
            let _ = write!(s, ",\"located_line\":{n}");
        }
        None => {
            let _ = s.write_str(",\"located_line\":0");
        }
    }
    match m.located_column {
        Some(n) => {
            let _ = write!(s, ",\"located_column\":{n}");
        }
        None => {
            let _ = s.write_str(",\"located_column\":0");
        }
    }
    s.push('}');
    s
}

/// 人读的打开报告（与 R1 起的版式兼容：**只增不改**）。
pub fn human_open(m: &RunMetrics) -> String {
    let mut s = String::with_capacity(400);
    if let Some(err) = &m.error {
        let _ = writeln!(s, "打开 {}：{err}", m.path);
        return s;
    }
    let o = &m.open;
    let _ = writeln!(
        s,
        "打开 {}：{} 字节，首屏 {} 字节，耗时 {} µs（映射）/ {} µs（总计）",
        m.path, o.file_bytes, o.read_bytes, o.map_us, o.total_us,
    );
    let _ = writeln!(
        s,
        "  编码 {} · 换行 {} · 语言 {} · 首屏 {} · 档位 {} · 排 {} 行 / 切出 {} 行{}",
        o.encoding,
        o.eol,
        o.language,
        human_bytes(o.read_bytes),
        o.tier,
        o.rows,
        o.scanned_lines,
        if o.has_long_line {
            " · 含超长行"
        } else {
            ""
        },
    );
    if let Some(n) = m.located_line {
        if let Some(col) = m.located_column {
            let _ = writeln!(
                s,
                "  → 定位到第 {} 行，第 {} 列",
                crate::index_worker::grouped(n),
                crate::index_worker::grouped(col)
            );
        } else {
            let _ = writeln!(s, "  → 定位到第 {} 行", crate::index_worker::grouped(n));
        }
    }
    s
}

/// 字节数的人读形式（`64 KiB` / `7 B`）。
fn human_bytes(n: u32) -> String {
    if n >= 1024 * 1024 {
        format!("{} MiB", n / (1024 * 1024))
    } else if n >= 1024 {
        format!("{} KiB", n / 1024)
    } else {
        format!("{n} B")
    }
}

/// JSON 字符串转义（六条规则 + 控制符兜底）。
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// 首帧提交之后、消息循环之前发一份「打开报告」。
///
/// # 为什么在这里发、而不是退出时发
///
/// 1. `--wait` 的调用方（外部工具）需要**在窗口还开着的时候**就拿到文件信息，
///    否则 `--wait` 就退化成「等一个黑盒」。
/// 2. `--startuptime` 的语义从 R2 起就是「首帧提交后报一次 T1」，不是退出前的总结。
/// 3. `--json --wait ... | ConvertFrom-Json` 因此能流式消费：进程还没退，JSON 已经到了。
///
/// 不带 `--startuptime` 时只发打开报告（`--json` 反而**一定**要发 —— 否则
/// `--json --wait` 的调用方永远等不到那一行）。
pub fn emit_before_loop(metrics: &RunMetrics, startuptime: bool, marks: &str) {
    if startuptime {
        // 与 main::emit 同一套字段：`marks` 是各阶段（名字 → elapsed µs）。
        println!("{}", with_marks(metrics, marks));
    } else {
        println!("{}", json_line(metrics));
    }
}

/// 主 JSON 行 + `marks` 对象。
///
/// `marks` 是 `"marks":{…},"total_us":N` 这样的片段（不带外层花括号），由
/// [`crate::marks_json`] 产出。合并结果是**一行**合法 JSON —— 括号配平由单测钉住。
pub fn with_marks(metrics: &RunMetrics, marks: &str) -> String {
    let mut line = json_line(metrics);
    if let Some(pos) = line.pop() {
        debug_assert_eq!(pos, '}');
        line.push(',');
        line.push_str(marks);
        line.push('}');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> RunMetrics {
        RunMetrics {
            path: "a.txt".into(),
            open: OpenMetrics {
                file_bytes: 1000,
                map_us: 5,
                first_screen_scan_us: 1,
                conformance_us: 2,
                layout_us: 3,
                total_us: 11,
                read_bytes: 1000,
                rows: 12,
                scanned_lines: 12,
                tier: "full",
                encoding: "UTF-8".into(),
                eol: "LF".into(),
                language: "纯文本".into(),
                has_long_line: false,
            },
            timeline: Some(Timeline {
                window_shown_us: 30_000,
                first_paint_us: 40_000,
                t1_us: 52_000,
                t3_us: 57_000,
                input_ready_present: true,
                committed: true,
                layer: "eager",
                painted: true,
            }),
            index: "ready",
            index_us: 1000,
            located_line: Some(12),
            located_column: Some(3),
            error: None,
        }
    }

    #[test]
    fn json_is_single_line_and_has_no_unescaped_newline() {
        let j = json_line(&ok());
        assert_eq!(j.lines().count(), 1);
        assert!(j.starts_with('{'));
        assert!(j.ends_with('}'));
    }

    #[test]
    fn json_carries_the_spec_fields() {
        let j = json_line(&ok());
        for needle in [
            "\"probe\":\"editor\"",
            "\"ok\":true",
            "\"exit_code\":0",
            "\"map_us\":5",
            "\"first_screen_layout_us\":3",
            "\"tier\":\"full\"",
            "\"t1_us\":52000",
            "\"t3_us\":57000",
            "\"t3_measured\":true",
            "\"located_line\":12",
            "\"located_column\":3",
        ] {
            assert!(j.contains(needle), "缺少 {needle}：{j}");
        }
    }

    // ── 阶段四 0.1：`t3_us` 的「0 是没测，不是 0 µs」必须能从 JSON 读出来 ──
    //
    // 它怎么才会红：
    //   ① `json_line` 不再输出 `t3_measured`（消费者又得去 `marks` 里猜）；
    //   ② `t3_measured` 写死成 `true`（那会让 `--quit-after-first-frame` 的样本
    //      把占位的 `t3_us: 0` 报成一个测量值）；
    //   ③ 写死成 `false`（那会让所有真值都被读成「没测」）。
    #[test]
    fn json_tells_a_measured_t3_apart_from_the_placeholder_zero() {
        // 测了：`t3_us` 是真值，`t3_measured` 是 true。
        let measured = ok();
        let j = json_line(&measured);
        assert!(j.contains("\"t3_measured\":true"), "{j}");
        assert!(j.contains("\"t3_us\":57000"), "{j}");

        // 没测（`--quit-after-first-frame` 的形态）：占位 0，而 `t3_measured` 是 false。
        // 两个字段一起读，JSON 消费者才区分得出「0」与「没测」。
        let mut unmeasured = ok();
        let t = unmeasured.timeline.as_mut().expect("上面刚设过");
        t.t3_us = 0;
        t.input_ready_present = false;
        let j = json_line(&unmeasured);
        assert!(j.contains("\"t3_measured\":false"), "{j}");
        assert!(j.contains("\"t3_us\":0"), "{j}");
    }

    #[test]
    fn json_without_window_says_so() {
        let mut m = ok();
        m.timeline = None;
        let j = json_line(&m);
        assert!(j.contains("\"window\":false"), "{j}");
        assert!(!j.contains("t1_us"), "没有窗口就不该报 T1：{j}");
        assert!(!j.contains("t3_us"), "没有窗口就不该报 T3：{j}");
    }

    #[test]
    fn json_error_run_has_exit_code_1() {
        let mut m = ok();
        m.error = Some("找不到文件".into());
        m.located_line = None;
        let j = json_line(&m);
        assert!(j.contains("\"ok\":false"), "{j}");
        assert!(j.contains("\"exit_code\":1"), "{j}");
        assert!(j.contains("\"error\":\"找不到文件\""), "{j}");
        assert!(j.contains("\"located_line\":0"), "缺省不写 null：{j}");
    }

    #[test]
    fn json_escapes_windows_paths_and_quotes() {
        let mut m = ok();
        m.path = "C:\\我的 目录\\a\"b.txt".into();
        let j = json_line(&m);
        assert!(j.contains("C:\\\\我的 目录\\\\a\\\"b.txt"), "{j}");
        // 转义后的串里不应出现裸的控制符
        assert!(!j.contains('\n'));
    }

    #[test]
    fn escape_rules() {
        assert_eq!(escape("a\"b"), "a\\\"b");
        assert_eq!(escape(r"a\b"), r"a\\b");
        assert_eq!(escape("a\nb"), "a\\nb");
        assert_eq!(escape("\u{1}"), "\\u0001");
        // 中文原样保留（不必转成 \uXXXX）
        assert_eq!(escape("中文"), "中文");
    }

    #[test]
    fn human_report_mentions_every_metric() {
        let s = human_open(&ok());
        for needle in ["a.txt", "1000 字节", "5 µs", "11 µs", "第 12 行"] {
            assert!(s.contains(needle), "缺少 {needle}：{s}");
        }
    }

    #[test]
    fn with_marks_keeps_braces_balanced() {
        let m = ok();
        let j = with_marks(&m, "\"marks\":{\"map_open\":5},\"total_us\":11");
        assert_eq!(j.matches('{').count(), j.matches('}').count(), "{j}");
        assert!(j.contains(",\"marks\":{\"map_open\":5}"), "{j}");
        assert!(j.ends_with("}"), "{j}");
    }

    #[test]
    fn human_report_of_a_failure_is_one_line_with_the_reason() {
        let mut m = ok();
        m.error = Some("不是文件".into());
        let s = human_open(&m);
        assert_eq!(s.lines().count(), 1);
        assert!(s.contains("不是文件"), "{s}");
    }
}
