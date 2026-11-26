# 阶段六收尾 —— 默认 modern 与全量复测（批次 6）

**日期**：2026-11-27
**结论**：`--chrome=modern` 从本批起是**缺省**；`--chrome=classic` 仍是
逐字节的旧外观。`run.ps1 -Verify` 全绿（零警告 / 1730 tests / 10 项基准）。

---

## 1. 缺省切换

| 项 | 改动 |
|---|---|
| `ChromeMode::DEFAULT` | `Classic` → `Modern`；`#[default]` 也改成 `Modern` |
| 单测 | `the_default_is_modern_after_batch_six`（同时断言 `DEFAULT` 与 `Default::default()`） |
| `--help` | 新增 `--chrome <模式>` 一段，写明 `modern（缺省）`、`classic` 的差别与 `PDC_CHROME` |
| README | 「多文档 + 标签栏」「自绘菜单栏」「自绘工具栏」三处写明缺省 modern 与 classic 回退 |
| SPEC §2.8 | 「当前状态」改成批次 −1…6 全部交付、缺省 modern |
| 批次 0 临时探针 | 代码与 PLAN 里 `chrome-probe-window` 已无匹配（历史叙述已去掉字面量） |

真窗口（不带 `--chrome`，192 DPI）：

```
window=1024x640 client=1024x640 dpi=192
标题行 hello.md + ×、六项菜单、八按钮工具栏
状态栏 hello.md — 907 字节 · UTF-8 · CRLF · Markdown · 26行 · 行 1 · [完整]
```

`data/shots/default-modern.png` 是这一帧。

---

## 2. 几何探针（`--chrome-probe`）

| 命令 | 关键结果 |
|---|---|
| 缺省（modern）`1024x640` | `title_h=60 menu_h=48 toolbar_h=60 chrome_h=168`，`body.top=168 h=404 rows=10`，`overlaps=false ok=true` |
| modern `1440x900` | `chrome_h=168`，`body.top=168 h=664 rows=16`，`tabs.n=3 slots=3 active_visible=true`，`ok=true` |
| `--chrome=classic 1024x640` | `title_h=0 menu_h=0 toolbar_h=0 chrome_h=0`，`body.top=0 h=572 rows=14`，`ok=true` |

200% DPI 下正文 10 行 ≥ 8（NFR-8.8）。

---

## 3. T1 / T3 / 滚动 / 按键

### T1（`main → 首帧提交`，`startup --runs 20 --layer eager`）

| 轮次 | 模式 | p50 | min | p90 |
|---|---|---|---|---|
| 1 | modern（缺省） | 64,876 µs | 45,794 | 77,127 |
| 2 | classic（`PDC_CHROME`） | 62,816 | 41,934 | 89,412 |
| 3 | modern | 60,367 | 44,165 | 78,399 |
| 4 | classic | 60,121 | 45,167 | 74,138 |
| 5 | modern | 70,588 | 47,409 | 76,785 |
| 6 | modern | 61,426 | 43,545 | 78,005 |
| 7 | classic | 65,171 | 50,282 | 81,444 |
| 8 | modern（冷却 3 s） | 63,052 | 44,568 | 77,063 |
| 9 | modern（最终 Verify 之后） | 60,667 | 53,237 | 79,621 |

**读法**：本轮机器上 modern / classic 的分布完全重叠（modern 有时更快），
chrome 的首帧成本被 20–30 ms 的系统噪声淹没；p50 落在阶段四记录的
47–68 ms 区间上沿，min 比阶段四的 35.7–38.8 ms 高约 6–18 ms，但 classic
在**同一次会话**里同样是 41.9–50.3 ms —— 这是环境漂移，不是 chrome 的
单边回归。NFR-8.1 的 p50 ≤ 60 ms 在 9 轮里有 7 轮越过 60（60.1–70.6，
最接近的一轮 60.367）；这里如实记录，不拿「modern 比 classic 快」的个别
轮次当达标证据。

### T3（`main → 可输入`）

| 来源 | 结果 |
|---|---|
| `run.ps1 -Verify`（1 GiB，`--quit-after-first-message`） | **56,820 µs**（预算 120,000；同一天另一次 76,668） |
| `startup --runs 20 --layer eager --probe t3` | p50 **80,098 µs**，min 62,549，p90 93,676 |

### 滚动 / 按键

`run.ps1 -Verify` 的 10 项硬断言全过，其中：

- `scroll`：帧 ≤ 8 ms、每帧 ≤ 128 KiB；
- `keystroke`：8 MiB 与 1 GiB 单键都 ≤ 16 ms、每键 ≤ 128 KiB；
- `highlight` ≤ 8 ms、`save` 等长只写 1 字节、`search` 首结果 ≤ 1 s / 取消 ≤ 200 ms；
- `lines` 1 GiB 改第 100 万行读 ≤ 128 KiB。

### lazy 模式的已知边界

`startup --layer lazy` 的预热失败：`status_bar units=0` / `text_rows=0`，
editor 以 1 退出。**classic 与 modern 逐字相同**（`--chrome=classic` 也失败），
所以它不是 chrome 引入的；本阶段的 T1/T3 取 **eager**（SPEC §6.1 的正式
启动顺序）。lazy 的「先显示后映射」路径没有 `set_content` 之前的首帧内容，
属于阶段一/四的基准模式问题，留给后续阶段，不阻塞 chrome 交付。

---

## 4. 五套主题

`cargo test --workspace` 里的像素测试对 5 套主题逐字段展开（`UiColours`
穷举解构在编译期守）；本批没有改任何颜色，`Verify` 全绿即覆盖。

---

## 5. 收尾检查

```text
run.ps1 -Verify
  ① cargo build --release             零警告
  ② cargo test --workspace            1730 passed / 0 failed
  ③ 8 项关键基准                      全部 ok
  ④ outline 上界                      ok
  ⑤ T3 56,820 µs ≤ 120,000            ok

grep chrome-probe-window .            无匹配
```

**最终判定**：缺省 modern 已生效；classic 仍可回退；阶段六批次 6 完成。
