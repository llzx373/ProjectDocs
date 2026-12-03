//! **ROADMAP 切片 F2**：Ctrl+滚轮缩放的**纯档位**与字号换算。
//!
//! # 这个模块为什么存在
//!
//! 「缩放」最容易被写成两套真相：快捷键改一套字宽、设置页改另一套；或者
//! 视图层画一套字、命中层量另一套字。前者会让「按 Ctrl+滚轮回到 100%」与
//! 「在设置页把 `font.size` 改回 15」得到不同的屏幕；后者会让光标、选区、
//! 软换行、minimap 与点击位置互相偏移 —— 那正是切片 H 收口过一次的那类 bug。
//!
//! 所以本模块只做一件事：把「缩放百分比」翻译成**唯一的** `(字号, 行高)`，
//! 再由 `view::set_font_metrics` 装进进程级度量。绘制、命中、行号槽、软换行、
//! 折叠、minimap 全都已经读那一份度量（而不是各自算），于是「一份字宽」在
//! 结构上成立。
//!
//! # 一张表
//!
//! | 项 | 规则 |
//! |---|---|
//! | 档位 | `80% … 200%`，步进 `10%`（13 档；滚轮一格 = 一档） |
//! | 字号 | `round(基准字号 × 百分比 / 100)`，夹到 `8–32 px`（与 `font.size` 同一范围） |
//! | 行高 | `round(基准行高 × 百分比 / 100)`，夹到 `12–48 px`（与 `font.line_height` 同一范围） |
//! | 越界 | 档位夹在两端；文字仍按**已夹紧**的字号画，并在状态栏说明「已是上限 / 字号已到上限」 |
//! | 持久化 | 生效值写回 `font.size` / `font.line_height`（**一次**原子写回，见 `Store::set_many`） |
//! | 重启 | 视觉字号保持（文件里就是缩放后的值）；百分比按新基准回到 `100%` |
//!
//! 「重启后百分比回到 100%」是有意的：缩放是**相对当前基准**的倍数，而基准就是
//! 磁盘上的 `font.size`。若把百分比也持久化，用户手改 `font.size` 之后两者就会
//! 互相矛盾（显示 120% 但字号是 20）。宁可百分比从 100 起算，也不留一个假的乘数。
//!
//! # 零 Win32
//!
//! 本模块不 `use windows::*`：输入是几个整数，输出是几个整数与一句话。于是
//! 档位、夹紧、越界文案全部能在 `cargo test` 里钉住，不必开窗口。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `the_levels_are_the_documented_grid` | 步进改成 5 / 上限改成 300 |
//! | `stepping_stops_at_both_ends` | 去掉 `saturating` / 夹紧 |
//! | `zoomed_metrics_scale_size_and_line_height` | 只放大字号、不放大行高 |
//! | `the_font_limits_are_visible_when_they_bite` | 夹紧后不再给出原因（静默） |
//! | `a_percent_is_snapped_to_the_nearest_level` | 直接返回原百分比（档位表失去意义） |
//! | `the_status_text_names_the_percentage` | 状态栏只说「缩放」不说百分比 |

#[cfg(not(test))]
use std::sync::atomic::{AtomicU32, Ordering};
#[cfg(not(test))]
use std::sync::Mutex;

/// 百分比步进。
pub const STEP: u32 = 10;
/// 最小百分比。
pub const MIN_PERCENT: u32 = 80;
/// 最大百分比。
pub const MAX_PERCENT: u32 = 200;

/// 全部档位（升序）。
///
/// 13 档是「一眼能数完、滚轮又够细」的折中：80%/90%/100% 覆盖「屏幕小或多窗口」，
/// 110–150 覆盖日常，160–200 覆盖「演示 / 远看」。100% 必须在表里 ——
/// 用户按 `Ctrl+0` 要回到一个**恰好等于设置值**的位置。
pub const LEVELS: [u32; 13] = [
    80, 90, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190, 200,
];

/// 字号下限（与设置项 `font.size` 的 schema 同一范围）。
pub const MIN_SIZE_PX: i32 = 8;
/// 字号上限。
pub const MAX_SIZE_PX: i32 = 32;
/// 行高下限（与设置项 `font.line_height` 的 schema 同一范围）。
pub const MIN_LINE_HEIGHT_PX: i32 = 12;
/// 行高上限。
pub const MAX_LINE_HEIGHT_PX: i32 = 48;

/// 把字号夹进界面允许的范围。
///
/// **唯一来源**：`view::FontMetrics::clamped` 也调它 —— 于是「缩放到 200% 时字号
/// 到顶」与「设置页写 40 被拒」是同一组数字。
#[inline]
pub fn clamp_size(px: i32) -> i32 {
    px.clamp(MIN_SIZE_PX, MAX_SIZE_PX)
}

/// 把行高夹进界面允许的范围（与 [`clamp_size`] 同一条纪律）。
#[inline]
pub fn clamp_line_height(px: i32) -> i32 {
    px.clamp(MIN_LINE_HEIGHT_PX, MAX_LINE_HEIGHT_PX)
}

/// 一个缩放档位（不变量：`percent()` 一定是 [`LEVELS`] 之一）。
///
/// 用「被夹紧的百分比」而不是「档位下标」：下标在 `LEVELS` 增删时会失效，
/// 而百分比是**用户看得见**的那个数（状态栏、文档、设置文件都写它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Level(u32);

impl Default for Level {
    fn default() -> Self {
        Self(100)
    }
}

impl Level {
    /// 当前百分比。
    pub fn percent(self) -> u32 {
        self.0
    }

    /// 在 [`LEVELS`] 里的下标。
    pub fn index(self) -> usize {
        LEVELS.iter().position(|p| *p == self.0).unwrap_or(2)
    }

    /// 走 `delta` 档（正 = 放大）。到两端**夹紧**，不会绕回。
    pub fn step(self, delta: i32) -> Self {
        if delta == 0 {
            return self;
        }
        let last = LEVELS.len() as i32 - 1;
        let index = (self.index() as i32 + delta).clamp(0, last);
        Self(LEVELS[index as usize])
    }

    /// 再走 `delta` 档会不会越界（状态栏用它给出「已是上限」）。
    pub fn at_limit(self, delta: i32) -> bool {
        let last = LEVELS.len() as i32 - 1;
        let next = self.index() as i32 + delta;
        next < 0 || next > last
    }
}

/// 把一个任意百分比**吸附**到最近的档位并夹紧。
///
/// 设置文件里的 `font.size` 换算成百分比时不会是整十（例如 24 px → 160%），
/// 而档位表只有整十；吸附让「读进来的值」落在一个真实的档位上。
pub fn level_for_percent(percent: u32) -> Level {
    let clamped = percent.clamp(MIN_PERCENT, MAX_PERCENT);
    let snapped = ((clamped + STEP / 2) / STEP) * STEP;
    let snapped = snapped.clamp(MIN_PERCENT, MAX_PERCENT);
    let nearest = LEVELS
        .iter()
        .copied()
        .min_by_key(|candidate| candidate.abs_diff(snapped))
        .unwrap_or(100);
    Level(nearest)
}

/// 正文字号度量的两个数（96 DPI 逻辑像素）。
///
/// 刻意不用 `view::FontMetrics`：那个类型带着字体族与 GDI 口径，属于绘制层；
/// 本模块只关心两个会被缩放的数字。`app` 负责把两者互换（一处）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// 字号（px 高度，正数）。
    pub size_px: i32,
    /// 行距（px，96 DPI）。
    pub line_height_px: i32,
}

impl Metrics {
    /// 缺省（与 `view::FontMetrics::DEFAULT` 一致：Consolas 15 / 20）。
    pub const DEFAULT: Self = Self {
        size_px: 15,
        line_height_px: 20,
    };
}

/// 把基准度量按档位放大 / 缩小，并夹进字号与行高的合法范围。
///
/// 四舍五入用 `+den/2` 的整数写法（没有浮点）：`15 × 110% = 16.5 → 17`。
pub fn zoom_metrics(base: Metrics, level: Level) -> Metrics {
    let size = (base.size_px.max(1) * level.percent() as i32 + 50) / 100;
    let line = (base.line_height_px.max(1) * level.percent() as i32 + 50) / 100;
    Metrics {
        size_px: clamp_size(size),
        line_height_px: clamp_line_height(line),
    }
}

/// 档位生效之后，字号 / 行高是不是被**夹紧**限制住了（状态栏的可见原因）。
///
/// 返回 `None` 表示没有撞界；否则给一句人话。撞界不是错误 —— 但它必须可见，
/// 否则用户会看到「再滚一格字号不变」而不知道为什么。
pub fn limit_reason(base: Metrics, level: Level) -> Option<&'static str> {
    let raw_size = (base.size_px.max(1) * level.percent() as i32 + 50) / 100;
    let raw_line = (base.line_height_px.max(1) * level.percent() as i32 + 50) / 100;
    if raw_size > MAX_SIZE_PX {
        Some("字号已到上限 32 px")
    } else if raw_line > MAX_LINE_HEIGHT_PX {
        Some("行高已到上限 48 px")
    } else if raw_size < MIN_SIZE_PX {
        Some("字号已到下限 8 px")
    } else if raw_line < MIN_LINE_HEIGHT_PX {
        Some("行高已到下限 12 px")
    } else {
        None
    }
}

/// 状态栏那一句话：`缩放 120%（字号 18 px）`；撞界时追加原因。
pub fn status_text(base: Metrics, level: Level) -> String {
    let metrics = zoom_metrics(base, level);
    let mut text = format!(
        "缩放 {}%（字号 {} px · 行高 {} px）",
        level.percent(),
        metrics.size_px,
        metrics.line_height_px
    );
    if let Some(reason) = limit_reason(base, level) {
        text.push_str(" · ");
        text.push_str(reason);
    }
    if level.at_limit(1) {
        text.push_str(" · 已是上限");
    } else if level.at_limit(-1) {
        text.push_str(" · 已是最小");
    }
    text
}

/// **100% 对应的基准度量**（启动时由 `startup_prefs` 装；设置页改字号时重装）。
///
/// # 测试构建是线程局部
///
/// 与 `view::set_font_metrics` 同一条理由：缩放档位与基准是进程级状态，而
/// `cargo test` 并行跑；`cfg(test)` 下每条测试线程各看自己的一份，生产构建不变。
#[cfg(not(test))]
static BASE: Mutex<Metrics> = Mutex::new(Metrics::DEFAULT);
/// 当前档位（百分比；读写都是原子的）。
#[cfg(not(test))]
static CURRENT: AtomicU32 = AtomicU32::new(100);

#[cfg(test)]
thread_local! {
    static BASE: std::cell::Cell<Metrics> = const { std::cell::Cell::new(Metrics::DEFAULT) };
    static CURRENT: std::cell::Cell<u32> = const { std::cell::Cell::new(100) };
}

/// 装一次基准度量（启动与设置页改 `font.size` / `font.line_height` 时）。
pub fn set_base(metrics: Metrics) {
    let clamped = Metrics {
        size_px: clamp_size(metrics.size_px),
        line_height_px: clamp_line_height(metrics.line_height_px),
    };
    #[cfg(not(test))]
    {
        *BASE.lock().unwrap_or_else(|e| e.into_inner()) = clamped;
    }
    #[cfg(test)]
    {
        BASE.with(|slot| slot.set(clamped));
    }
}

/// 当前基准度量。
pub fn base() -> Metrics {
    #[cfg(not(test))]
    {
        *BASE.lock().unwrap_or_else(|e| e.into_inner())
    }
    #[cfg(test)]
    {
        BASE.with(|slot| slot.get())
    }
}

/// 装当前档位（越界的百分比按 [`level_for_percent`] 吸附）。
pub fn set_level(level: Level) {
    #[cfg(not(test))]
    {
        CURRENT.store(level.percent(), Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        CURRENT.with(|slot| slot.set(level.percent()));
    }
}

/// 当前档位。
pub fn level() -> Level {
    #[cfg(not(test))]
    let percent = CURRENT.load(Ordering::Relaxed);
    #[cfg(test)]
    let percent = CURRENT.with(|slot| slot.get());
    level_for_percent(percent)
}

/// 当前档位对应的**生效**度量（`base × level`，已夹紧）。
pub fn current_metrics() -> Metrics {
    zoom_metrics(base(), level())
}

/// 回到 100%（启动路径装一次；设置页直接改字号时也回到它）。
pub fn reset(metrics: Metrics) {
    set_base(metrics);
    set_level(Level::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 档位表就是文档里写的那一条：80–200、步进 10、恰好 13 档。
    #[test]
    fn the_levels_are_the_documented_grid() {
        assert_eq!(LEVELS.len(), 13);
        assert_eq!(LEVELS[0], MIN_PERCENT);
        assert_eq!(LEVELS[LEVELS.len() - 1], MAX_PERCENT);
        for pair in LEVELS.windows(2) {
            assert_eq!(pair[1] - pair[0], STEP, "{pair:?}");
        }
        assert!(LEVELS.contains(&100), "100% 必须在表里");
    }

    /// 滚轮走档：到两端夹紧、不绕回。
    #[test]
    fn stepping_stops_at_both_ends() {
        let start = Level::default();
        assert_eq!(start.step(1).percent(), 110);
        assert_eq!(start.step(-1).percent(), 90);
        let top = Level(MAX_PERCENT);
        assert_eq!(top.step(1), top, "到顶再放大必须停住");
        assert!(top.at_limit(1));
        let bottom = Level(MIN_PERCENT);
        assert_eq!(bottom.step(-1), bottom);
        assert!(bottom.at_limit(-1));
        assert!(!start.at_limit(1) && !start.at_limit(-1));
    }

    /// 字号与行高**一起**缩放（只放大字号是这里最典型的错）。
    #[test]
    fn zoomed_metrics_scale_size_and_line_height() {
        let base = Metrics::DEFAULT;
        assert_eq!(
            zoom_metrics(base, Level(80)),
            Metrics {
                size_px: 12,
                line_height_px: 16
            }
        );
        assert_eq!(
            zoom_metrics(base, Level(200)),
            Metrics {
                size_px: 30,
                line_height_px: 40
            }
        );
        assert_eq!(zoom_metrics(base, Level::default()), base);
        // 110%：15 → 17（16.5 四舍五入）、20 → 22。
        assert_eq!(
            zoom_metrics(base, Level(110)),
            Metrics {
                size_px: 17,
                line_height_px: 22
            }
        );
    }

    /// 撞到字号 / 行高上界时**不静默**：度量被夹紧，并且给出一句原因。
    #[test]
    fn the_font_limits_are_visible_when_they_bite() {
        let base = Metrics {
            size_px: 24,
            line_height_px: 30,
        };
        let metrics = zoom_metrics(base, Level(200));
        assert_eq!(metrics.size_px, MAX_SIZE_PX, "字号必须夹到 32");
        assert_eq!(metrics.line_height_px, 48);
        let reason = limit_reason(base, Level(200)).expect("撞界必须给出原因");
        assert!(reason.contains("上限"), "{reason}");
        let text = status_text(base, Level(200));
        assert!(text.contains("200%"), "{text}");
        assert!(text.contains("上限"), "{text}");
        // 没撞界时没有任何原因。
        assert_eq!(limit_reason(Metrics::DEFAULT, Level(150)), None);
    }

    /// 任意百分比 → 最近的档位；两端夹紧。
    #[test]
    fn a_percent_is_snapped_to_the_nearest_level() {
        assert_eq!(level_for_percent(0).percent(), MIN_PERCENT);
        assert_eq!(level_for_percent(999).percent(), MAX_PERCENT);
        assert_eq!(level_for_percent(104).percent(), 100);
        assert_eq!(level_for_percent(106).percent(), 110);
        assert_eq!(level_for_percent(150).percent(), 150);
        for level in LEVELS {
            assert_eq!(level_for_percent(level).percent(), level);
        }
    }

    /// 状态栏的句子说清百分比与生效字号；两端还要说「已是上限 / 最小」。
    #[test]
    fn the_status_text_names_the_percentage() {
        let text = status_text(Metrics::DEFAULT, Level(120));
        assert!(text.contains("120%"), "{text}");
        assert!(text.contains("字号 18 px"), "{text}");
        assert!(status_text(Metrics::DEFAULT, Level(MAX_PERCENT)).contains("已是上限"));
        assert!(status_text(Metrics::DEFAULT, Level(MIN_PERCENT)).contains("已是最小"));
    }

    /// 进程级基准 / 档位：`reset` 之后 `current_metrics() == 基准`。
    ///
    /// 取 `with_cell_test()` 的进程级门：缩放 / 字体度量是**进程级**状态，
    /// 与 `app` 的缩放测试并行跑会互相覆盖（与 `minimap` 的全局开关同一条纪律）。
    #[test]
    fn the_runtime_state_starts_at_one_hundred_percent() {
        let gate = crate::app::test_gate::with_cell_test();
        // 进程级状态：测试自己还原，避免污染并行的缩放测试。
        let saved_base = base();
        let saved_level = level();
        reset(Metrics {
            size_px: 18,
            line_height_px: 24,
        });
        assert_eq!(level().percent(), 100);
        assert_eq!(
            current_metrics(),
            Metrics {
                size_px: 18,
                line_height_px: 24
            }
        );
        set_level(Level(150));
        assert_eq!(
            current_metrics(),
            Metrics {
                size_px: 27,
                line_height_px: 36
            }
        );
        set_base(saved_base);
        set_level(saved_level);
        drop(gate);
    }
}
