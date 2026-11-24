"""
**浅色背景变体**（Apple 的 "light / dark appearance" 要求）。

为什么需要
----------
本套图标是**深色主题优先**设计的（编辑器主界面 `#1E1E1E`），所以很多字形用
白色笔画压在彩色底板上 —— 在深色工具栏上对比度 17:1，很漂亮；
但在浅色工具栏（`#F6F6F6`）上，白笔画对白背景只有 **1.08:1**，等于消失。
Apple 要求任何图标在两种外观下都达到可辨对比（正文 4.5:1 / 大图形 3:1）。

做法
----
不重画几何，只做**颜色替换**：把「浅色笔画」换成「同色相的深色」，
其余（底板、渐变、投影）完全不动。这样两版是同一个图标，不是两个图标。

只处理确有问题的图标：底板本身是深色/高饱和的（`collapse` / `expand` /
`bold` / `italic` / `regex` / `goto-line` / `save` / `cancel` / `word-case` 等）。
底板本身是白色/浅灰的那些（`sidebar` / `split-view` / `outline`）不需要变体 ——
它们在浅色背景上已经有边框定义轮廓。
"""

from __future__ import annotations

import copy
import re

# 在「浅色背景」上会消失的笔画色 → 替换成的深色。
#
# **关键约束：一张图里的层次关系必须保住。** 首版把 `#C98BEF`（镜圈）和
# `#F7F0FF`（镜片玻璃）都映到同一个 `#7A32A8`，放大镜就变成了一坨实心紫色 ——
# 对比度上去了，图标却没了。所以这张表是「逐个图标看过的映射」，
# 同色相的不同明度各占一档，不允许合并。
LIGHT_FIX = {
    # 纯白/近白 → 深灰（在彩色底板上仍然清晰）
    "#FFFFFF": "#3A3A3C",
    "#F2F2F7": "#3A3A3C",
    "#F7F7FA": "#48484A",
    "#E5E5EA": "#48484A",
    "#EDEDF2": "#58585C",
    # 紫系：镜圈(浅紫) 与 镜片(近白玻璃) 必须保持"圈浅、片深"的层次
    "#C98BEF": "#C79AE8",   # 镜圈：仍是很浅的紫
    "#F7F0FF": "#EDE2F8",   # 镜片玻璃：近白（不能压深，否则整个镜子变实心）
    "#E5CFF8": "#E4D2F5",   # 高光
    "#7A32A8": "#7A32A8",   # 加号/深紫构件：本来就是深色，不动
    # 黄系
    "#FFF8DC": "#8F6000",
    "#FFECAD": "#8F6000",
    "#FFF5C9": "#A97600",
    "#FFE070": "#8F6000",
    "#FFE58C": "#A97600",
    "#FFF3C0": "#A97600",
    "#FFC4A8": "#C25E00",
    "#FFE3C2": "#C25E00",
    # 绿系
    "#A8F5C8": "#16803C",
    "#5CE39A": "#16803C",
    "#3CE07F": "#16803C",
    # 蓝系
    "#BFE1FF": "#0B4C99",
    "#D6EFFF": "#0B4C99",
    "#E8F6FF": "#0B4C99",
    "#F2F8FF": "#0B4C99",
    # 红系
    "#FF7A70": "#8E1B12",
    "#FF5F55": "#C4271D",
    # 中性灰（用于格线/表盘底）
    "#D1D1D6": "#8E8E93",
    "#C7C7CC": "#8E8E93",
    "#AEAEB2": "#8E8E93",
}

# 这些图标的底板本身就是浅色/白纸，浅色变体没有意义（也不该改它们的笔画）
SKIP = {"sidebar", "split-view", "outline", "preview", "open", "new", "copy",
        "paste", "find", "find-next", "save", "encoding", "theme", "line-ending",
        "readonly", "terminal", "wrap-arrow", "progress", "index-scan", "cancel"}


def _needs_fix(src: str) -> bool:
    """底板是深色/高饱和 → 白笔画在浅底上会丢。"""
    body = src
    has_dark_plate = any(t in body for t in (
        'c.solid(', 'stroke="#1C1C1E"', 'stroke="#48484A"', '"#007AFF"', '"#34C759"',
        '"#FF3B30"', '"#AF52DE"', '"#FF9500"', '"#5856D6"', '"#0B4C99"',
    ))
    has_white_glyph = '"#FFFFFF"' in body or "WHITE" in body
    return has_dark_plate and has_white_glyph


def shape_differs(a, b) -> bool:
    """变体是否真的改了颜色（没改就不必多出 3 张一模一样的 PNG）。"""
    if len(a.shapes) != len(b.shapes):
        return True
    for sa, sb in zip(a.shapes, b.shapes):
        if sa.attrs != sb.attrs or sa.grad != sb.grad:
            return True
    return False


def light_variant(canvas):
    """返回把浅色笔画换成深色后的画布副本（几何不变）。"""
    out = copy.deepcopy(canvas)
    for sh in out.shapes:
        for key in ("fill", "color", "stroke"):
            v = sh.attrs.get(key)
            if isinstance(v, str) and v.upper() in LIGHT_FIX:
                sh.attrs[key] = LIGHT_FIX[v.upper()]
            elif isinstance(v, tuple) and isinstance(v[0], str) and v[0].upper() in LIGHT_FIX:
                sh.attrs[key] = (LIGHT_FIX[v[0].upper()], v[1])
        if sh.grad:
            new = []
            for off, col in sh.grad:
                if isinstance(col, str) and col.upper() in LIGHT_FIX:
                    new.append((off, LIGHT_FIX[col.upper()]))
                elif isinstance(col, tuple) and col[0].upper() in LIGHT_FIX:
                    new.append((off, (LIGHT_FIX[col[0].upper()], col[1])))
                else:
                    new.append((off, col))
            sh.grad = new
    return out
