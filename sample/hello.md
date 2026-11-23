R3 样例：行切分 / CJK 宽度 / Tab / emoji（一屏内看完）

中文与英文混排，列宽应当整齐：
| 世界 | a | a世界b |
| あア | b | bあアc |
| ，。 | c | c，。d |
| ＡＢ | d | dＡＢe |

Tab 制表位（4 列）：
	a	从第 0 列推到第 4 列
ab	从第 2 列推到第 4 列
abc	从第 3 列推到第 4 列
abcd	从第 4 列推到第 8 列
世界	从第 4 列推到第 8 列（汉字算 2 列）

Emoji 与符号：😀 🎉 ✓ ❌ → ★

长行水平裁剪（不换行，超出视口即截断）：
yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy

行号与实际行一一对应：
第 1 行 line 1
第 2 行 line 2
第 3 行 line 3
第 4 行 line 4
第 5 行 line 5
