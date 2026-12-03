//! **ROADMAP 切片 G（§4.7）**：Web 预览的**纯逻辑** —— Markdown → HTML、`pdc://`
//! 协议与链接解析、大文档阈值、安全策略、运行时判据、IPC 消息白名单。
//!
//! # 一句话
//!
//! 把「预览面用 WebView2 画什么、能访问什么、什么时候不该用它」做成**零 Win32**
//! 的判据，于是每一条都能在 `cargo test` 里被钉住；`crates/shell/src/webview_host.rs`
//! 只负责把 `wry` 的窗口建出来、把这里算出的字符串喂进去。
//!
//! # 为什么单独一个模块（而不是继续长在 `preview.rs` 里）
//!
//! | 模块 | 负责 | 零 Win32 | 谁读它 |
//! |---|---|---|---|
//! | [`crate::preview`] | **自绘**预览：块级解析、折行、视口 | 是 | `view::draw_preview_panel` |
//! | **`webpreview`** | Web 预览：HTML、协议、阈值、CSP、IPC、纯预览页的导航栈 | **是** | `webview_host` / `app` |
//! | `webview_host` | `wry` + WebView2 的窗口与生命周期 | 否（只在 Windows 编） | `app` |
//!
//! 自绘预览**保留**为降级路径（ADR §2.5、SPEC FR-5.5）。两条路都从
//! [`crate::preview::BlockSource`] 之外的**同一个** `Document` 取字节，但编码方式不同：
//! 自绘只读一屏（`window_from`），Web 预览要整份 HTML（受 [`policy::MAX_WEB_BYTES`]
//! 与 [`policy::MAX_WEB_LINES`] 约束）。
//!
//! # 一、渲染：`pulldown-cmark`，但序列化自己写
//!
//! 用 `pulldown-cmark` 的**事件流**（`into_offset_iter`），自己写标签，理由只有一个：
//! G2 的双页同步需要 `data-source-line`，而库自带的 `push_html` 不写它。
//!
//! | 输入 | 输出 | 测试 |
//! |---|---|---|
//! | 标题 / 段落 / 列表 / 代码块 / 表格 / 强调 / 链接 / 图片 | 同名 HTML 元素，块级元素带 `data-source-line="行号"` | `html_maps_every_block_kind_and_writes_source_lines` |
//! | GFM 任务列表 / 删除线 | `☑` / `☐` 与 `<del>` | `gfm_task_lists_and_strikethrough_survive_rendering` |
//! | Markdown 里的原始 HTML | **转义成文本**（`<script>` 不会变成标签） | `raw_html_is_escaped_never_emitted` |
//! | `javascript:` / `data:` / 远程图片 / `file://` | 链接降级为文字、图片降级为替代文字 | `dangerous_targets_never_reach_the_page` |
//!
//! # 二、协议：`pdc://` 只服务工作区根内
//!
//! Windows 上 `wry` 会把自定义协议改写成 `http://pdc.<host>/…`（WebView2 的非标准
//! 协议 workaround），处理器拿回的是 `pdc://…` 原形。所以本模块同时有**两种形态**：
//!
//! | 形态 | 例子 | 用在哪 |
//! |---|---|---|
//! | 规范形 | `pdc://file/C%3A/work/a.png` | 解析 / 判定 / 测试 |
//! | 页面形 | `http://pdc.file/C%3A/work/a.png` | HTML 属性里真正写的 |
//!
//! [`url::page_url`] / [`url::request_path`] 是两种形态之间**唯一**的换算点。
//!
//! # 三、安全：默认拒绝（ADR §2.3 / SPEC FR-5.5c）
//!
//! | 能力 | 默认 | 落地 |
//! |---|---|---|
//! | 脚本 | 禁 | CSP `script-src 'none'`；页面里不注册任何可被页面调用的 IPC |
//! | 网络 | 禁 | CSP `default-src 'none'`；`img-src` 只放 `http://pdc.file` |
//! | 本地文件 | 工作区任一根内只读 | [`url::resolve`] + [`url::is_within_roots`]，越界 → 拒绝 |
//! | 下载 / 弹窗 / 开发者工具 | 禁 | `webview_host` 的 handler（`NewWindowResponse::Deny` / 下载拒绝 / `with_devtools(false)`） |
//! | 外链 | 先确认 | [`policy::nav_decision`] 返回 [`policy::Nav::External`]，交给系统浏览器 |
//!
//! # 四、降级：四类原因都要可见（SPEC FR-5.5 / G4）
//!
//! [`policy::decide`] 是**唯一**的入口 —— 输入「设置项 + 运行时是否可用 + 文档统计」，
//! 输出「用哪个引擎 + 为什么」。`app::open_preview` 只读这个结果，于是「什么时候
//! 该回退」不会在 UI 里再写一遍。
//!
//! # 五、纯预览页（G3）
//!
//! [`pure`] 是纯预览页的**导航栈与模式状态**：链接怎么分类（Markdown / HTML 压栈、
//! 锚点不压栈、外链先确认、越界 / `file://` 拒绝）、栈的上界与位置、标题栏那一行。
//! 它同样零 Win32、零 IO —— `app::enter_pure_preview` 只把这里的结论接到绘制与
//! WebView 上，于是「后退到哪一页」可以在 `cargo test` 里直接断言。
//!
//! **红法**（每条都对应一个测试）：
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「缺运行时不回退」 | 把 [`policy::decide`] 里 `available == false` 那条分支删掉 |
//! | 「阈值不生效」 | 把 [`policy::decide`] 的 `stats.bytes > limit` 改成 `>=` 之外的任何放松 |
//! | 「`..` 能穿越」 | 删掉 [`url::resolve`] 里的 `has_parent_component` 检查 |
//! | 「原始 HTML 被放行」 | 把 [`html::render_markdown`] 里 `Event::Html` 的分支改成直出 |
//! | 「`javascript:` 变成 href」 | 把 [`url::resolve`] 里 `javascript` 那条改成 `External` |
//! | 「IPC 收任意消息」 | 把 [`ipc::parse`] 的 `t` 白名单删掉 |
//! | 「锚点也压栈」 | 把 [`pure::Session::navigate`] 里 `Anchor` 的分支改成压栈 |
//! | 「栈没有上界」 | 删掉 [`pure::Stack::push`] 里的 `MAX_DEPTH` 判断 |

pub mod events;
pub mod html;
pub mod ipc;
pub mod policy;
pub mod pure;
pub mod runtime;
pub mod url;
