//! 换行符识别（SPEC FR-1.3）—— 复用 R3 的 [`stats`] / [`LineSplitter`](crate::lines::LineBlockScanner)。
//!
//! # 只读前 1 MiB
//!
//! FR-1.3 的口径是「统计前 1 MiB 的 LF/CRLF/CR」。这个上界不是随手定的：一个 1 GiB 的
//! 文件如果按全文统计换行，打开就要多几百毫秒 —— 那正是「打开时间与文件大小无关」
//! 要消灭的东西。换行风格在**头 1 MiB** 里已经足够稳定（没有一个真实的编辑器会在
//! 第 2 MiB 突然换风格而不在头 1 MiB 露出任何迹象）。
//!
//! 读取由调用方负责（传进来一段 `&[u8]`），本模块**不做 IO**：
//!
//! - `benches/open` 传 `doc.read_range(0, 1 MiB)` 的前 64 KiB（首屏窗口，零额外成本）；
//! - `conformance` 传完整的 1 MiB，验证「1 MiB 上界」这条需求本身。
//!
//! # 为什么复用 `stats` 而不是再写一遍
//!
//! `stats`（R3 的 `lib.rs`）已经逐字节统计 `cr` / `lf` / `crlf`，并且有一整套
//! 「恒等式 + 混合」单测钉着它。换行识别要的正是这三个数 —— **再写一遍只会多一处
//! 可能与 `stats` 不一致的实现**。R5 的教训（状态栏两个段用一个槽位）就是
//! 「同一件事有两份定义」的直接后果。
//!
//! [`LineSplitter`]: crate::lines::LineBlockScanner

use crate::stats;

/// 换行符识别默认看多少字节（FR-1.3：前 1 MiB）。
pub const EOL_PROBE_BYTES: u32 = 1024 * 1024;

/// 识别出的换行符。
///
/// `Mixed` **带主导类型**（FR-1.3 点名要求「混合时提示主导类型」）：
/// 只说「混合」而不说主导，用户在状态栏里看不出这个文件主要是什么风格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    /// 只有 `\n`。
    Lf,
    /// 只有 `\r\n`。
    Crlf,
    /// 只有 `\r`（老 Mac 风格）。
    Cr,
    /// 混排：`dominant` 是出现最多的那一种。
    ///
    /// `dominant` 的类型是 [`Basic`] 而不是 `Eol`：`Mixed { dominant: Mixed { .. } }`
    /// 是一个**没有意义的状态**（「混合」不可能被「混合」主导）。用类型把它排除掉，
    /// 校验逻辑与状态栏的 `match` 因此都不需要处理「混合的混合」。
    Mixed {
        /// 占比最高的那一种。
        dominant: Basic,
    },
}

/// 三种**基本**换行符（[`Eol::Mixed`] 的主导类型只能是其中一种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basic {
    /// `\n`。
    Lf,
    /// `\r\n`。
    Crlf,
    /// `\r`。
    Cr,
}

impl Basic {
    /// 状态栏里的名字。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Cr => "CR",
        }
    }

    /// 行尾字节。
    pub const fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Lf => b"\n",
            Self::Crlf => b"\r\n",
            Self::Cr => b"\r",
        }
    }

    /// 提升成 [`Eol`]。
    pub const fn as_eol(self) -> Eol {
        match self {
            Self::Lf => Eol::Lf,
            Self::Crlf => Eol::Crlf,
            Self::Cr => Eol::Cr,
        }
    }
}

impl Eol {
    /// 状态栏与技术报告里的稳定名字。**不可随意改名**（截图与日志按它比对）。
    ///
    /// 混合时形如 `混合（CRLF 主导）` —— 「主导」两个字是 FR-1.3 的点名要求。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Cr => "CR",
            Self::Mixed {
                dominant: Basic::Crlf,
            } => "混合（CRLF 主导）",
            Self::Mixed {
                dominant: Basic::Cr,
            } => "混合（CR 主导）",
            Self::Mixed {
                dominant: Basic::Lf,
            } => "混合（LF 主导）",
        }
    }

    /// 是否混合。
    pub const fn is_mixed(self) -> bool {
        matches!(self, Self::Mixed { .. })
    }

    /// 归一化之后的行尾字节（供将来保存时统一换行用；本阶段只是 API 完整性）。
    pub const fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Lf => b"\n",
            Self::Crlf => b"\r\n",
            Self::Cr => b"\r",
            Self::Mixed { dominant } => dominant.as_bytes(),
        }
    }

    /// 主导类型的名字（非混合时就是它自己）。
    pub const fn dominant_name(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Cr => "CR",
            Self::Mixed { dominant } => dominant.name(),
        }
    }
}

/// 一次识别的完整结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    /// 换行风格。
    pub eol: Eol,
    /// 实际统计了多少字节（≤ [`EOL_PROBE_BYTES`]）。
    pub bytes: u32,
    /// 三种行尾各自的个数：`(lf, crlf, cr)`。
    ///
    /// 顺序与 [`crate::TextStats`] 的字段顺序不同（那个是 cr/lf/crlf）—— 这里按
    /// 「用户认知频率」排，并明确写在类型上，避免调用方按位置瞎猜。
    pub counts: (u32, u32, u32),
}

impl Detected {
    /// 行尾总数。
    pub const fn total(&self) -> u32 {
        self.counts.0 + self.counts.1 + self.counts.2
    }

    /// 没有行尾时的名字（单行文件）。
    pub const fn eol_name(&self) -> &'static str {
        self.eol.name()
    }
}

/// 识别一段字节的换行风格。
///
/// # 无行尾 / 空输入
///
/// 空文件与「一整行没有换行」的文件都报 [`Eol::Lf`]：这是所有平台的默认值，
/// 也是「没有反例时的合理缺省」。状态栏因此不会显示「换行符：未知」这种无从判断的答案。
///
/// # 平局怎么办
///
/// 「LF 2 个、CRLF 2 个」这种平局按固定优先级 `CRLF > LF > CR` 决定主导：
/// Windows 用户遇到平局时最可能想要 CRLF，而这个函数在 Windows 优先的产品里
/// 服务于一个 Windows 用户。这条规则写进单测，而不是留给下一次的人去猜。
pub fn detect(bytes: &[u8]) -> Detected {
    let probe = &bytes[..bytes.len().min(EOL_PROBE_BYTES as usize)];
    let st = stats(probe);
    let counts = (st.lf, st.crlf, st.cr);
    let eol = classify(st.lf, st.crlf, st.cr);
    Detected {
        eol,
        bytes: probe.len() as u32,
        counts,
    }
}

/// 三种基本行尾 → [`Eol`]（`stats` 的三个计数已经保证 CRLF 不在 cr/lf 里重复计）。
fn classify(lf: u32, crlf: u32, cr: u32) -> Eol {
    let present = u8::from(lf > 0) + u8::from(crlf > 0) + u8::from(cr > 0);
    match present {
        0 => Eol::Lf, // 没有行尾：缺省 LF
        1 => {
            if lf > 0 {
                Eol::Lf
            } else if crlf > 0 {
                Eol::Crlf
            } else {
                Eol::Cr
            }
        }
        _ => {
            // 混合：取最多的那个；平局按 CRLF > LF > CR。
            let dominant = if crlf >= lf && crlf >= cr {
                Basic::Crlf
            } else if lf >= cr {
                Basic::Lf
            } else {
                Basic::Cr
            };
            Eol::Mixed { dominant }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_lf() {
        let d = detect(b"a\nb\nc\n");
        assert_eq!(d.eol, Eol::Lf);
        assert_eq!(d.counts, (3, 0, 0));
        assert_eq!(d.total(), 3);
        assert_eq!(d.eol_name(), "LF");
        assert_eq!(d.eol.as_bytes(), b"\n");
        assert!(!d.eol.is_mixed());
    }

    #[test]
    fn pure_crlf() {
        let d = detect(b"a\r\nb\r\nc\r\n");
        assert_eq!(d.eol, Eol::Crlf);
        assert_eq!(d.counts, (0, 3, 0));
        assert_eq!(d.eol_name(), "CRLF");
        assert_eq!(d.eol.as_bytes(), b"\r\n");
    }

    #[test]
    fn pure_cr() {
        let d = detect(b"a\rb\rc\r");
        assert_eq!(d.eol, Eol::Cr);
        assert_eq!(d.counts, (0, 0, 3));
        assert_eq!(d.eol_name(), "CR");
        assert_eq!(d.eol.as_bytes(), b"\r");
    }

    #[test]
    fn mixed_reports_the_dominant_kind() {
        // CRLF 3 个、LF 1 个 → CRLF 主导。
        let d = detect(b"a\r\nb\r\nc\r\nd\n");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Crlf
            }
        );
        assert_eq!(d.eol_name(), "混合（CRLF 主导）");
        assert!(d.eol.is_mixed());
        assert_eq!(d.eol.as_bytes(), b"\r\n");

        // LF 3 个、CR 1 个 → LF 主导。
        let d = detect(b"a\nb\nc\nd\r");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Lf
            }
        );
        assert_eq!(d.eol_name(), "混合（LF 主导）");

        // CR 3 个、CRLF 1 个 → CR 主导。
        let d = detect(b"a\rb\rc\rd\r\n");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Cr
            }
        );
        assert_eq!(d.eol_name(), "混合（CR 主导）");
    }

    #[test]
    fn tie_goes_to_crlf_then_lf() {
        // 平局规则写进单测：CRLF > LF > CR。
        let d = detect(b"a\r\nb\n");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Crlf
            }
        );
        let d = detect(b"a\nb\r");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Lf
            }
        );
        // 三种各一个：CRLF 赢。
        let d = detect(b"a\r\nb\nc\r");
        assert_eq!(
            d.eol,
            Eol::Mixed {
                dominant: Basic::Crlf
            }
        );
    }

    #[test]
    fn crlf_is_not_counted_as_lf_plus_cr() {
        // 与 `stats` 的恒等式对齐：CRLF 只在 crlf 里计一次。
        let d = detect(b"one\r\ntwo\r\n");
        assert_eq!(d.counts, (0, 2, 0));
        assert_eq!(d.total(), 2);
    }

    #[test]
    fn empty_and_single_line_default_to_lf() {
        assert_eq!(detect(b"").eol, Eol::Lf);
        assert_eq!(detect(b"").total(), 0);
        assert_eq!(detect(b"no eol at all").eol, Eol::Lf);
        assert_eq!(detect(b"no eol at all").bytes, 13);
    }

    #[test]
    fn only_the_first_mebibyte_is_inspected() {
        // FR-1.3 的上界：1 MiB 之后的内容不参与判定。
        let mut data = vec![b'x'; EOL_PROBE_BYTES as usize];
        // 补齐后仍然是 0 个行尾：再补一大段 CRLF，全部落在 1 MiB 之后。
        data.extend_from_slice(b"\r\n\r\n\r\n");
        let d = detect(&data);
        assert_eq!(d.bytes, EOL_PROBE_BYTES);
        assert_eq!(d.total(), 0, "1 MiB 之后的行尾不该被统计");
        assert_eq!(d.eol, Eol::Lf);
    }

    #[test]
    fn mixed_at_the_probe_boundary_is_still_correct() {
        // 1 MiB 的 LF 之后接 CRLF：只看前 1 MiB → 仍然报纯 LF。
        let mut data = vec![b'\n'; EOL_PROBE_BYTES as usize];
        data.extend_from_slice(b"\r\n");
        let d = detect(&data);
        assert_eq!(d.eol, Eol::Lf);
        assert_eq!(d.counts.1, 0);
    }

    #[test]
    fn agrees_with_r3_stats() {
        // 「复用 R3 的 stats」这条需求的直接断言：两边数出的行尾必须一致。
        for case in [
            &b"a\nb\r\nc\rd"[..],
            b"\n\r\n\r",
            b"only text",
            b"",
            b"\r\n",
        ] {
            let st = crate::stats(case);
            let d = detect(case);
            assert_eq!(d.counts.0, st.lf, "case={case:?}");
            assert_eq!(d.counts.1, st.crlf, "case={case:?}");
            assert_eq!(d.counts.2, st.cr, "case={case:?}");
            assert_eq!(d.total(), st.eol_total(), "case={case:?}");
        }
    }

    #[test]
    fn binary_bytes_do_not_panic() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 256) as u8).collect();
        let d = detect(&data);
        // 只要不 panic 并给出一个确定值即可。
        assert_eq!(d.bytes, 10_000);
    }
}
