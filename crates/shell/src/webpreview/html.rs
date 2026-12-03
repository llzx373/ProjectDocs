//! **Markdown → HTML**：块级元素带 `data-source-line`，原始 HTML 一律转义。
//!
//! # 为什么自己序列化（而不是 `pulldown_cmark::html::push_html`）
//!
//! G2 的双页同步要「预览里的这一块对应源码第几行」。`push_html` 写的是标准标签，
//! 没有一个字节能回答那个问题；而 `into_offset_iter` 给每个事件的**源字节区间**，
//! 于是「这个块从哪一行开始」是一次换行计数。代价是本文件要自己写一遍标签映射
//! （见下面那张表），收益是预览与源码之间有一条**结构化的**映射，而不是靠
//! 正则去猜。
//!
//! | Markdown | HTML | 备注 |
//! |---|---|---|
//! | 标题 | `<hN id="slug" data-source-line="L">` | `id` 是 GFM 式 slug；供 `#锚点` 用 |
//! | 段落 / 引用 / 列表 / 代码块 / 表格 | 同名标签 + `data-source-line` | 块级元素才带行号 |
//! | 强调 / 删除线 / 行内代码 | `<em>` / `<del>` / `<code>` | 行内不带行号（块级已经带了） |
//! | 任务列表 | `<span class="task">☑</span>` | 不用 `<input>`：预览是只读的 |
//! | 链接 / 图片 | [`super::url::Target`] 决定 | 外部 → 带 `data-external`；越界 → `<span class="blocked">` |
//! | 原始 HTML | **转义成文本**（块级包在 `<pre class="raw-html">` 里） | ADR §2.3：Markdown 里的 HTML 默认按文本显示 |
//!
//! # 安全：三种「变坏」的形状都被挡在页面之外
//!
//! | 输入 | 结果 |
//! |---|---|
//! | `<script>alert(1)</script>` | `&lt;script&gt;alert(1)&lt;/script&gt;`（纯文本） |
//! | `[x](javascript:alert(1))` | `<span class="blocked">x</span>`（没有 `href`） |
//! | `![a](https://evil/x.png)` | `<span class="blocked">a</span>`（没有 `src`，不会发请求） |
//!
//! 再加上 [`super::policy::CSP`]（另有一层），这两道是**独立的**：即使这里漏了，
//! CSP 也拦；即使 CSP 没生效，这里也不会写出危险属性。
//!
//! # 红法
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「原始 HTML 被放行」 | 把 `Event::Html` 分支里的 `escape(...)` 改成直出 |
//! | 「`javascript:` 进了 href」 | 把 [`render_markdown`] 里 `Target::Blocked` 分支改成 `<a href=…>` |
//! | 「块没有行号」 | 删掉 [`block_open`] 里的 `data-source-line` |

use std::path::PathBuf;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::policy::CSP;
use super::url::{self, Target};

/// 一套 CSS 颜色（由 `crate::theme::Theme` 换算出来；测试里用 [`Palette::default`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    /// 页面背景。
    pub bg: String,
    /// 正文前景。
    pub fg: String,
    /// 次要文字（行内代码 / 边框说明）。
    pub muted: String,
    /// 分隔线 / 表格线。
    pub border: String,
    /// 代码块背景。
    pub code_bg: String,
    /// 链接颜色。
    pub link: String,
}

impl Palette {
    /// 背景色的 RGB（给 WebView2 的 `background_color` 用，避免加载前白闪）。
    pub fn bg_rgb(&self) -> (u8, u8, u8) {
        let text = self.bg.trim_start_matches('#');
        if text.len() >= 6 {
            let parse = |range: std::ops::Range<usize>| {
                u8::from_str_radix(&text[range], 16).unwrap_or(30)
            };
            return (parse(0..2), parse(2..4), parse(4..6));
        }
        (30, 30, 30)
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            bg: "#1e1e1e".into(),
            fg: "#d4d4d4".into(),
            muted: "#6a9955".into(),
            border: "#3c3c3c".into(),
            code_bg: "#2a2a2a".into(),
            link: "#569cd6".into(),
        }
    }
}

/// 从编辑器主题换算一份 CSS 颜色（`COLORREF` = `0x00BBGGRR`）。
pub fn palette_from(theme: &crate::theme::Theme) -> Palette {
    use projectdocs_highlight::Style;
    Palette {
        bg: css_colour(theme.ui.bg),
        fg: css_colour(theme.ui.fg),
        muted: css_colour(theme.syntax.get(Style::Comment)),
        border: css_colour(theme.ui.gutter_bg),
        code_bg: css_colour(theme.ui.current_line_bg),
        link: css_colour(theme.syntax.get(Style::Keyword)),
    }
}

/// `COLORREF` → `#rrggbb`。
pub fn css_colour(colour: u32) -> String {
    let r = colour & 0xff;
    let g = (colour >> 8) & 0xff;
    let b = (colour >> 16) & 0xff;
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// HTML 转义（文本与属性值共用）。
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 属性值转义（双引号属性里单引号是安全的，保留它让 CSP 可读）。
pub fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 把一份 Markdown 渲染成**完整 HTML 文档**。
///
/// `doc_dir` 是文档所在目录（相对链接的基准）；`roots` 是工作区根列表。
pub fn render_markdown(
    source: &str,
    doc_dir: Option<&std::path::Path>,
    roots: &[PathBuf],
    palette: &Palette,
    title: &str,
) -> String {
    let body = render_body(source, doc_dir, roots);
    document(title, &body, palette)
}

/// 只渲染 `<body>` 的内容（测试与「纯预览页」复用）。
pub fn render_body(source: &str, doc_dir: Option<&std::path::Path>, roots: &[PathBuf]) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_GFM);
    let parser = Parser::new_ext(source, options).into_offset_iter();

    let mut out = String::with_capacity(source.len() + source.len() / 4);
    // 行号换算：`into_offset_iter` 的起点单调递增，于是换行计数只扫一遍源文本。
    let mut scanned = 0usize;
    let mut line = 1u64;
    // 开场标签的「上下班」状态。
    let mut table_aligns: Vec<Alignment> = Vec::new();
    let mut table_body_open = false;
    let mut in_table_head = false;
    let mut cell_is_th = false;
    let mut cell_index = 0usize;
    // 链接 / 图片：关闭时要写对标签。
    let mut link_open = false;
    let mut image: Option<ImageState> = None;
    // 标题：内容要缓冲到 `End` 才能算出 slug 并写 id。
    let mut heading: Option<Heading> = None;

    for (event, range) in parser {
        // ① 标题里的行内事件先缓冲。
        if let Some(h) = heading.as_mut() {
            if !matches!(event, Event::End(TagEnd::Heading(_))) {
                inline_into_heading(h, &event);
                continue;
            }
        }
        match event {
            Event::Start(tag) => {
                if let Tag::Heading { level, .. } = &tag {
                    line = advance(line, &mut scanned, source, range.start);
                    heading = Some(Heading {
                        level: *level,
                        line,
                        slug: String::new(),
                        html: String::new(),
                    });
                    continue;
                }
                line = advance(line, &mut scanned, source, range.start);
                match &tag {
                    Tag::Table(aligns) => {
                        table_aligns = aligns.clone();
                        table_body_open = false;
                        open(&mut out, "table", line);
                    }
                    Tag::TableHead => {
                        in_table_head = true;
                        out.push_str("<thead><tr>");
                    }
                    Tag::TableRow => {
                        cell_index = 0;
                        out.push_str("<tr>");
                    }
                    Tag::TableCell => {
                        cell_is_th = in_table_head;
                        out.push_str(if cell_is_th { "<th" } else { "<td" });
                        if let Some(align) = table_aligns.get(cell_index) {
                            let css = match align {
                                Alignment::Left => "left",
                                Alignment::Center => "center",
                                Alignment::Right => "right",
                                Alignment::None => "",
                            };
                            if !css.is_empty() {
                                out.push_str(" style=\"text-align:");
                                out.push_str(css);
                                out.push('"');
                            }
                        }
                        out.push('>');
                    }
                    Tag::Link { dest_url, title, .. } => {
                        open_link(&mut out, &dest_url, title.as_ref(), doc_dir, roots);
                        link_open = true;
                    }
                    Tag::Image { dest_url, title, .. } => {
                        image = Some(open_image(
                            &mut out,
                            &dest_url,
                            title.as_ref(),
                            doc_dir,
                            roots,
                        ));
                    }
                    Tag::CodeBlock(kind) => {
                        out.push_str("<pre");
                        line_attr(&mut out, line);
                        out.push_str("><code");
                        if let CodeBlockKind::Fenced(info) = kind {
                            let language = info.split_whitespace().next().unwrap_or("");
                            if !language.is_empty() {
                                out.push_str(" class=\"language-");
                                out.push_str(&escape(language));
                                out.push('"');
                            }
                        }
                        out.push('>');
                    }
                    Tag::HtmlBlock => {
                        out.push_str("<pre class=\"raw-html\"");
                        line_attr(&mut out, line);
                        out.push('>');
                    }
                    Tag::Paragraph => open(&mut out, "p", line),
                    Tag::BlockQuote(_) => open(&mut out, "blockquote", line),
                    Tag::List(start) => match start {
                        Some(first) => {
                            out.push_str("<ol start=\"");
                            out.push_str(&first.to_string());
                            out.push('"');
                            line_attr(&mut out, line);
                            out.push('>');
                        }
                        None => open(&mut out, "ul", line),
                    },
                    Tag::Item => out.push_str("<li>"),
                    Tag::Emphasis => out.push_str("<em>"),
                    Tag::Strong => out.push_str("<strong>"),
                    Tag::Strikethrough => out.push_str("<del>"),
                    Tag::Superscript => out.push_str("<sup>"),
                    Tag::Subscript => out.push_str("<sub>"),
                    Tag::FootnoteDefinition(label) => {
                        out.push_str("<div class=\"footnote\"><span class=\"label\">[");
                        out.push_str(&escape(label));
                        out.push_str("]</span> ");
                    }
                    Tag::DefinitionList => open(&mut out, "dl", line),
                    Tag::DefinitionListTitle => out.push_str("<dt>"),
                    Tag::DefinitionListDefinition => out.push_str("<dd>"),
                    Tag::MetadataBlock(_) => {}
                    // 标题在循环开头就 `continue` 了（内容要缓冲到 `End` 才能算 slug）。
                    Tag::Heading { .. } => {}
                }
            }
            Event::End(tag) => match tag {
                TagEnd::Heading(level) => {
                    if let Some(h) = heading.take() {
                        let slug = slugify(&h.slug);
                        let id = if slug.is_empty() {
                            format!("h-{}", h.line)
                        } else {
                            slug
                        };
                        out.push('<');
                        out.push_str(heading_tag(h.level));
                        out.push_str(" id=\"");
                        out.push_str(&escape(&id));
                        out.push('"');
                        line_attr(&mut out, h.line);
                        out.push('>');
                        out.push_str(&h.html);
                        out.push_str("</");
                        out.push_str(heading_tag(h.level));
                        out.push_str(">\n");
                    } else {
                        out.push_str("</");
                        out.push_str(heading_tag(level));
                        out.push_str(">\n");
                    }
                }
                TagEnd::Paragraph => out.push_str("</p>\n"),
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>\n"),
                TagEnd::CodeBlock => out.push_str("</code></pre>\n"),
                TagEnd::HtmlBlock => out.push_str("</pre>\n"),
                TagEnd::List(ordered) => out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" }),
                TagEnd::Item => out.push_str("</li>\n"),
                TagEnd::Table => {
                    if table_body_open {
                        out.push_str("</tbody>");
                    }
                    out.push_str("</table>\n");
                    table_body_open = false;
                }
                TagEnd::TableHead => {
                    out.push_str("</tr></thead><tbody>");
                    in_table_head = false;
                    table_body_open = true;
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    out.push_str(if cell_is_th { "</th>" } else { "</td>" });
                    cell_index += 1;
                }
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Superscript => out.push_str("</sup>"),
                TagEnd::Subscript => out.push_str("</sub>"),
                TagEnd::Link => {
                    if link_open {
                        out.push_str("</a>");
                        link_open = false;
                    }
                }
                TagEnd::Image => {
                    if let Some(state) = image.take() {
                        match state {
                            ImageState::Tag { title } => {
                                if !title.is_empty() {
                                    out.push_str("\" title=\"");
                                    out.push_str(&escape(&title));
                                }
                                out.push_str("\">");
                            }
                            ImageState::Span => out.push_str("</span>"),
                        }
                    }
                }
                TagEnd::FootnoteDefinition => out.push_str("</div>\n"),
                TagEnd::DefinitionList => out.push_str("</dl>\n"),
                TagEnd::DefinitionListTitle => out.push_str("</dt>"),
                TagEnd::DefinitionListDefinition => out.push_str("</dd>"),
                TagEnd::MetadataBlock(_) => {}
            },
            Event::Text(text) => out.push_str(&escape(&text)),
            Event::Code(text) => {
                out.push_str("<code>");
                out.push_str(&escape(&text));
                out.push_str("</code>");
            }
            // **安全边界**：Markdown 里的原始 HTML 一律按文本显示。
            Event::Html(html) => out.push_str(&escape(&html)),
            Event::InlineHtml(html) => out.push_str(&escape(&html)),
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>\n"),
            Event::Rule => {
                line = advance(line, &mut scanned, source, range.start);
                out.push_str("<hr");
                line_attr(&mut out, line);
                out.push_str(">\n");
            }
            Event::TaskListMarker(checked) => {
                out.push_str(if checked {
                    "<span class=\"task\">☑</span> "
                } else {
                    "<span class=\"task\">☐</span> "
                });
            }
            Event::FootnoteReference(label) => {
                out.push_str("<sup class=\"fn-ref\">[");
                out.push_str(&escape(&label));
                out.push_str("]</sup>");
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                out.push_str(&escape(&text));
            }
        }
    }
    out
}

/// 一帧渲染结果的完整 HTML 文档（CSP + 主题 + 排版样式全在里面）。
pub fn document(title: &str, body: &str, palette: &Palette) -> String {
    let mut out = String::with_capacity(body.len() + 2048);
    out.push_str("<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\n");
    out.push_str("<meta http-equiv=\"Content-Security-Policy\" content=\"");
    out.push_str(&escape_attr(CSP));
    out.push_str("\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str("<title>");
    out.push_str(&escape(title));
    out.push_str("</title>\n<style>\n");
    out.push_str(&stylesheet(palette));
    out.push_str("</style>\n</head>\n<body>\n<main class=\"markdown-body\">\n");
    out.push_str(body);
    out.push_str("\n</main>\n</body></html>\n");
    out
}

/// 排版样式（只依赖 [`Palette`]；`style-src 'unsafe-inline'` 放行它）。
fn stylesheet(p: &Palette) -> String {
    format!(
        r#"html{{color-scheme:light dark}}
body{{margin:0;padding:18px 22px 48px;background:{bg};color:{fg};
font-family:"Segoe UI","Microsoft YaHei UI",system-ui,sans-serif;
font-size:15px;line-height:1.65;overflow-wrap:break-word}}
.markdown-body{{max-width:60em;margin:0 auto}}
h1,h2,h3,h4,h5,h6{{line-height:1.3;margin:1.1em 0 .5em;font-weight:600}}
h1{{font-size:1.7em;border-bottom:1px solid {border};padding-bottom:.2em}}
h2{{font-size:1.4em;border-bottom:1px solid {border};padding-bottom:.2em}}
h3{{font-size:1.2em}} h4{{font-size:1.05em}}
p{{margin:.6em 0}}
a{{color:{link};text-decoration:none}} a:hover{{text-decoration:underline}}
a[data-external]{{border-bottom:1px dashed {link}}}
code{{font-family:Consolas,"Cascadia Mono",monospace;font-size:.92em;
background:{code_bg};border-radius:3px;padding:.1em .3em}}
pre{{background:{code_bg};border:1px solid {border};border-radius:6px;
padding:.8em 1em;overflow:auto;line-height:1.45}}
pre code{{background:none;padding:0;font-size:.9em}}
pre.raw-html{{color:{muted}}}
blockquote{{margin:.8em 0;padding:.2em 1em;border-left:4px solid {border};color:{muted}}}
ul,ol{{padding-left:1.6em;margin:.5em 0}}
li>p{{margin:.2em 0}}
.task{{font-family:"Segoe UI Symbol",sans-serif;margin-right:.1em}}
table{{border-collapse:collapse;margin:.8em 0;display:block;overflow:auto}}
th,td{{border:1px solid {border};padding:.35em .7em}}
thead th{{background:{code_bg}}}
hr{{border:0;border-top:1px solid {border};margin:1.2em 0}}
img{{max-width:100%;height:auto}}
.blocked{{color:{muted};border-bottom:1px dotted {muted};cursor:help}}
.footnote{{margin:.4em 0;color:{muted}}}
.footnote .label{{font-weight:600}}
sup.fn-ref{{color:{muted}}}
"#,
        bg = p.bg,
        fg = p.fg,
        muted = p.muted,
        border = p.border,
        code_bg = p.code_bg,
        link = p.link,
    )
}

// ── 内部 ────────────────────────────────────────────────────────────────

struct Heading {
    level: HeadingLevel,
    line: u64,
    slug: String,
    html: String,
}

fn heading_tag(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "h1",
        HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}

/// 把「源字节位置」推进到「1 基行号」。
fn advance(mut line: u64, scanned: &mut usize, source: &str, target: usize) -> u64 {
    if target <= *scanned {
        return line;
    }
    let target = target.min(source.len());
    let bytes = source.as_bytes();
    for byte in &bytes[*scanned..target] {
        if *byte == b'\n' {
            line += 1;
        }
    }
    *scanned = target;
    line
}

fn line_attr(out: &mut String, line: u64) {
    out.push_str(" data-source-line=\"");
    out.push_str(&line.to_string());
    out.push('"');
}

fn open(out: &mut String, tag: &str, line: u64) {
    out.push('<');
    out.push_str(tag);
    line_attr(out, line);
    out.push_str(">\n");
}

fn open_link(
    out: &mut String,
    dest: &str,
    title: &str,
    doc_dir: Option<&std::path::Path>,
    roots: &[PathBuf],
) {
    match url::resolve(doc_dir, dest, roots) {
        Target::Local { url, .. } => {
            out.push_str("<a href=\"");
            out.push_str(&escape(&url));
            out.push('"');
            if !title.is_empty() {
                out.push_str(" title=\"");
                out.push_str(&escape(title));
                out.push('"');
            }
            out.push('>');
        }
        Target::Anchor(anchor) => {
            out.push_str("<a href=\"#");
            out.push_str(&escape(&anchor));
            out.push_str("\">");
        }
        Target::External(url) => {
            // 页面不加载远程内容：带 `data-external`，点击时由导航处理器先确认。
            out.push_str("<a href=\"");
            out.push_str(&escape(&url));
            out.push_str("\" data-external=\"1\" title=\"外部链接（点击后先确认）\">");
        }
        Target::Blocked(reason) => {
            out.push_str("<span class=\"blocked\" title=\"");
            out.push_str(&escape(reason));
            out.push_str("\">");
        }
    }
}

/// 一个 `<img>` 的收尾方式（本地图片要补 `title` 再闭合标签；被拦下的只要 `</span>`）。
enum ImageState {
    /// 本地图片：`<img src="…" alt="…"` 已经写出，等 alt 文本。
    Tag {
        /// Markdown 的 `title`（在标签末尾补上）。
        title: String,
    },
    /// 被拦下 / 外部的图片：已经写出 `<span class="blocked">`，等替代文字。
    Span,
}

fn open_image(
    out: &mut String,
    dest: &str,
    title: &str,
    doc_dir: Option<&std::path::Path>,
    roots: &[PathBuf],
) -> ImageState {
    match url::resolve(doc_dir, dest, roots) {
        Target::Local { url, .. } => {
            out.push_str("<img src=\"");
            out.push_str(&escape(&url));
            out.push_str("\" alt=\"");
            ImageState::Tag {
                title: title.to_string(),
            }
        }
        Target::Blocked(reason) => {
            out.push_str("<span class=\"blocked\" title=\"");
            out.push_str(&escape(reason));
            out.push_str("\">");
            ImageState::Span
        }
        // 远程图片 / 锚点图片：**不写 `src`**，WebView 就不会为它发请求。
        Target::Anchor(_) | Target::External(_) => {
            out.push_str("<span class=\"blocked\" title=\"图片只能来自工作区内的本地文件\">");
            ImageState::Span
        }
    }
}

/// 标题里的行内事件：文本进 slug，标签进 html 缓冲。
fn inline_into_heading(heading: &mut Heading, event: &Event<'_>) {
    match event {
        Event::Text(text) => {
            heading.slug.push_str(text);
            heading.html.push_str(&escape(text));
        }
        Event::Code(text) => {
            heading.slug.push_str(text);
            heading.html.push_str("<code>");
            heading.html.push_str(&escape(text));
            heading.html.push_str("</code>");
        }
        Event::Start(tag) => heading.html.push_str(inline_open(tag)),
        Event::End(tag) => heading.html.push_str(inline_close(tag)),
        Event::SoftBreak | Event::HardBreak => heading.html.push(' '),
        Event::Html(html) | Event::InlineHtml(html) => {
            heading.slug.push_str(html);
            heading.html.push_str(&escape(html));
        }
        Event::TaskListMarker(checked) => {
            heading.html.push_str(if *checked { "☑" } else { "☐" });
        }
        _ => {}
    }
}

fn inline_open(tag: &Tag<'_>) -> &'static str {
    match tag {
        Tag::Emphasis => "<em>",
        Tag::Strong => "<strong>",
        Tag::Strikethrough => "<del>",
        Tag::Superscript => "<sup>",
        Tag::Subscript => "<sub>",
        _ => "",
    }
}

fn inline_close(tag: &TagEnd) -> &'static str {
    match tag {
        TagEnd::Emphasis => "</em>",
        TagEnd::Strong => "</strong>",
        TagEnd::Strikethrough => "</del>",
        TagEnd::Superscript => "</sup>",
        TagEnd::Subscript => "</sub>",
        _ => "",
    }
}

/// GFM 式 slug（小写、空白变 `-`、只留字母数字 / `-` / `_` / 中文）。
pub fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_dash = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !last_dash {
                out.push('-');
                last_dash = true;
            }
            continue;
        }
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_lowercase().next().unwrap_or(ch));
            last_dash = ch == '-';
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from(r"C:\work")]
    }

    fn render(source: &str) -> String {
        render_body(source, Some(Path::new(r"C:\work\guide")), &roots())
    }

    #[test]
    fn html_maps_every_block_kind_and_writes_source_lines() {
        let source = "\
# Title

A paragraph with **bold** and *italic* and `code`.

- one
- two

```rust
fn main() {}
```

| a | b |
|---|---|
| 1 | 2 |

> quote
";
        let html = render(source);
        for needle in [
            "<h1 id=\"title\" data-source-line=\"1\">Title</h1>",
            "<p data-source-line=\"3\">",
            "<strong>bold</strong>",
            "<em>italic</em>",
            "<code>code</code>",
            "<ul data-source-line=\"5\">",
            "<li>one</li>",
            "<pre data-source-line=\"8\"><code class=\"language-rust\">",
            "<table data-source-line=\"12\">",
            "<blockquote data-source-line=\"16\">",
        ] {
            assert!(html.contains(needle), "缺少 `{needle}`：\n{html}");
        }
    }

    #[test]
    fn gfm_task_lists_and_strikethrough_survive_rendering() {
        let html = render("- [ ] todo\n- [x] done\n\n~~gone~~\n");
        assert!(html.contains("☐"), "{html}");
        assert!(html.contains("☑"), "{html}");
        assert!(html.contains("<del>gone</del>"), "{html}");
    }

    #[test]
    fn raw_html_is_escaped_never_emitted() {
        let html = render("<script>alert(1)</script>\n\ntext <img src=x onerror=alert(1)>\n");
        assert!(!html.contains("<script"), "原始 HTML 不能变成标签：{html}");
        assert!(!html.contains("<img src=x"), "属性不能直出：{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"), "{html}");
    }

    #[test]
    fn dangerous_targets_never_reach_the_page() {
        let html = render(
            "[js](javascript:alert(1)) [file](file:///C:/Windows/win.ini) \
             ![remote](https://evil.example/x.png) [out](../secret.md)\n",
        );
        assert!(!html.contains("href=\"javascript:"), "{html}");
        assert!(!html.contains("href=\"file:"), "{html}");
        assert!(!html.contains("<img src=\"https://"), "远程图片不能有 src：{html}");
        assert!(!html.contains("secret.md"), "工作区外目标不能变成链接：{html}");
        assert!(html.contains("class=\"blocked\""), "{html}");
    }

    #[test]
    fn local_images_and_links_use_the_pdc_protocol() {
        let html = render("![alt](img/a.png)\n\n[doc](b.md)\n");
        assert!(html.contains("src=\"http://pdc.file/C:/work/guide/img/a.png\""), "{html}");
        assert!(html.contains("href=\"http://pdc.file/C:/work/guide/b.md\""), "{html}");
    }

    #[test]
    fn external_links_are_marked_and_never_loaded_in_the_page() {
        let html = render("[x](https://example.com/a)\n");
        assert!(html.contains("href=\"https://example.com/a\""), "{html}");
        assert!(html.contains("data-external=\"1\""), "{html}");
    }

    #[test]
    fn heading_ids_are_slugs_so_anchors_work() {
        let html = render("## 安装步骤\n\nSee [install](#安装步骤).\n");
        assert!(html.contains("id=\"安装步骤\""), "{html}");
        assert!(html.contains("href=\"#安装步骤\""), "{html}");
        assert_eq!(slugify("Hello World!"), "hello-world");
        assert_eq!(slugify("  a  b  "), "a-b");
    }

    #[test]
    fn the_document_shell_carries_the_csp_and_the_theme() {
        let palette = Palette::default();
        let doc = document("t", "<p data-source-line=\"1\">x</p>", &palette);
        assert!(doc.starts_with("<!doctype html>"), "{doc}");
        assert!(doc.contains("Content-Security-Policy"), "{doc}");
        assert!(doc.contains("script-src 'none'"), "{doc}");
        assert!(doc.contains(&palette.bg), "主题背景要写进样式：{doc}");
        assert!(doc.contains("<p data-source-line=\"1\">x</p>"), "{doc}");
    }

    #[test]
    fn text_and_attributes_are_escaped() {
        assert_eq!(escape("<a & \"b\">"), "&lt;a &amp; &quot;b&quot;&gt;");
        let html = render("a < b & c\n");
        assert!(html.contains("a &lt; b &amp; c"), "{html}");
    }

    #[test]
    fn colour_conversion_is_bgr_to_rgb() {
        // 0x00BBGGRR：0x0000FF 是红色（R=FF），0xFF0000 是蓝色（B=FF）。
        assert_eq!(css_colour(0x0000ff), "#ff0000");
        assert_eq!(css_colour(0xff0000), "#0000ff");
        assert_eq!(css_colour(0x00d4d4d4), "#d4d4d4");
    }
}
