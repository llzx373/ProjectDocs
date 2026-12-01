//! 有界视口内的词法括号配对；不做语义分析，也不扫描整份文件。

use projectdocs_highlight::{Spans, Style};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_LINES: usize = 256;
pub const MAX_PAIRS: usize = 4096;
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy)]
pub struct TokenLine<'a> {
    /// 这一行首字节的文档偏移。
    pub start: u64,
    pub bytes: &'a [u8],
    pub units: u16,
    pub spans: &'a Spans,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub open: u64,
    pub close: u64,
}

impl Pair {
    pub fn contains(self, offset: u64) -> bool {
        self.open == offset || self.close == offset
    }
}

fn closing(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => 0,
    }
}

fn lexical_styles(line: &TokenLine<'_>, out: &mut Vec<Style>) {
    out.clear();
    out.resize(line.bytes.len(), Style::Default);
    let mut starts = Vec::new();
    if projectdocs_highlight::attach::unit_starts(line.bytes, line.units, &mut starts).is_none() {
        return;
    }
    for unit in 0..line.units {
        let byte = starts[unit as usize] as usize;
        if byte < out.len() {
            out[byte] = line.spans.style_at(unit);
        }
    }
}

/// 找当前光标（或光标左边一个字节）所在的配对。只读可见且有界行。
pub fn pair_at(lines: &[TokenLine<'_>], caret: u64) -> Option<Pair> {
    if !enabled() {
        return None;
    }
    let mut stack: Vec<(u8, u64)> = Vec::new();
    let mut pairs = Vec::new();
    let mut styles = Vec::new();
    'scan: for line in lines.iter().take(MAX_LINES) {
        // 超长行不猜配对；其它可见行仍可配对。
        if line.bytes.len() > MAX_LINE_BYTES {
            continue;
        }
        lexical_styles(line, &mut styles);
        for (index, &byte) in line.bytes.iter().enumerate() {
            if matches!(styles[index], Style::String | Style::Comment) {
                continue;
            }
            let offset = line.start + index as u64;
            let close = closing(byte);
            if close != 0 {
                if stack.len() < MAX_PAIRS {
                    stack.push((byte, offset));
                }
                continue;
            }
            if !matches!(byte, b')' | b']' | b'}') {
                continue;
            }
            if let Some(&(open, open_offset)) = stack.last() {
                if closing(open) == byte {
                    stack.pop();
                    pairs.push(Pair {
                        open: open_offset,
                        close: offset,
                    });
                    if pairs.len() >= MAX_PAIRS {
                        break 'scan;
                    }
                }
            }
        }
    }
    [Some(caret), caret.checked_sub(1)]
        .into_iter()
        .flatten()
        .find_map(|offset| pairs.iter().copied().find(|pair| pair.contains(offset)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_highlight::{Engine, LineIn, Tier};
    use projectdocs_text::{Lang, RenderedLine, layout::layout_line};

    struct OwnedLine {
        start: u64,
        bytes: Vec<u8>,
        units: u16,
        spans: Spans,
    }

    fn rust_line(engine: &mut Engine, start: u64, text: &str) -> OwnedLine {
        let mut rendered = RenderedLine::default();
        layout_line(text.as_bytes(), 0, 1000, &mut rendered);
        let input = [LineIn {
            line_no: 0,
            bytes: text.as_bytes(),
            unit_count: rendered.unit_count() as u16,
            is_long: false,
        }];
        let out = engine.highlight_screen(0, &input, |_| None);
        OwnedLine {
            start,
            bytes: text.as_bytes().to_vec(),
            units: rendered.unit_count() as u16,
            spans: out[0].spans.clone(),
        }
    }

    fn with_line<T>(line: &OwnedLine, f: impl FnOnce(TokenLine<'_>) -> T) -> T {
        f(TokenLine {
            start: line.start,
            bytes: &line.bytes,
            units: line.units,
            spans: &line.spans,
        })
    }

    #[test]
    fn nested_pairs_work_at_both_sides_of_the_caret() {
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let line = rust_line(&mut engine, 100, "fn main() { call([1, 2]); }");
        let text = std::str::from_utf8(&line.bytes).unwrap();
        let open = 100 + text.find('[').unwrap() as u64;
        let close = 100 + text.find(']').unwrap() as u64;
        let pair = with_line(&line, |line| pair_at(&[line], open)).unwrap();
        assert_eq!((pair.open, pair.close), (open, close));
        assert_eq!(with_line(&line, |line| pair_at(&[line], close)), Some(pair));
        let after_close = rust_line(&mut engine, 0, "[x] ");
        assert!(with_line(&after_close, |line| pair_at(&[line], 3)).is_some());
    }

    #[test]
    fn strings_comments_and_mismatch_do_not_form_false_pairs() {
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let line = rust_line(&mut engine, 0, "let s = \"[(]\"; // [)]\n");
        assert!(with_line(&line, |line| pair_at(&[line], 9)).is_none());
        let mismatch = rust_line(&mut engine, 0, "fn main([)");
        assert!(with_line(&mismatch, |line| pair_at(&[line], 9)).is_none());
    }

    #[test]
    fn multiline_and_cjk_offsets_stay_in_document_coordinates() {
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let first = rust_line(&mut engine, 20, "fn 测试() {");
        let second = rust_line(&mut engine, 40, "}");
        let pair = with_line(&first, |a| with_line(&second, |b| pair_at(&[a, b], 40))).unwrap();
        assert_eq!(
            pair,
            Pair {
                open: 32,
                close: 40
            }
        );
    }

    #[test]
    fn a_close_hidden_by_folding_is_not_searched_outside_the_visible_neighbourhood() {
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let line = rust_line(&mut engine, 0, "fn main() {");
        assert!(with_line(&line, |line| pair_at(&[line], 11)).is_none());
    }

    #[test]
    fn long_lines_and_disabled_matching_degrade_without_scanning() {
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let long = format!("{}({})", "x".repeat(MAX_LINE_BYTES), ")");
        let line = rust_line(&mut engine, 0, &long);
        assert!(with_line(&line, |line| pair_at(&[line], MAX_LINE_BYTES as u64)).is_none());
        let pair = rust_line(&mut engine, 0, "(ok)");
        set_enabled(false);
        assert!(with_line(&pair, |line| pair_at(&[line], 0)).is_none());
        set_enabled(true);
        assert!(with_line(&pair, |line| pair_at(&[line], 0)).is_some());
    }
}
