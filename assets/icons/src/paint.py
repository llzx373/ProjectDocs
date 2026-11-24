"""
ProjectDocs 图标渲染器 —— 极小的向量画布。

设计要点
--------
* 坐标系：**501 × 501 单位画布**（原点左上，y 向下）。501 是奇数，所以正中心 (250.5, 250.5)
  是整数像素中心；同时它正好是 16/24/32/48/64/128/256 的公倍数，图标边缘落整数像素。
* 抗锯齿：**方框 4×4 / 圆形图标 6×6 超采样**，用 numpy 逐层做 **premultiplied alpha 的
  "over" 合成**（不是简单的 "inside" 布尔测试 —— 半透明玻璃、投影、内高光需要真正的叠加）。
  内部一律保留**线性光**值，只在导出时做 sRGB 编码（线性光下做渐变才不会有发灰的中段）。
* 每个形状只记录"怎么画"，可以被两种后端消费：
    - `Canvas.raster(size)`  → RGBA（Pillow），出 PNG/ICO
    - `Canvas.svg()`         → SVG 字符串（与 PNG 同一份几何，手写、与导出文件一致）
* 复用：形状不是"贴上去的"，而是按**每个色板**重画一遍（`shapes_for(palette)`），
  所以同一个文件既出彩色版也出单色「禁用」版，几何完全相同。

本文件只提供绘制手段，不含任何图标设计；设计在 `glyphs.py`。
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field

import numpy as np

# ── Apple HIG 常量 ──────────────────────────────────────────────────────────
# 来源：Apple Human Interface Guidelines「App icons」+ WWDC25「Meet the new app
# icon」。真机规格是「1024 画布里的 832 二次方角块」，本画布 501 按比例换算。
#
#   832 / 1024 = 0.8125          → 块边长 = 501 × 0.8125 ≈ 407，四边各留 ~47
#   185 / 832  = 0.2224（角半径） → 本画布 ≈ 90.6
#   480 / 1024 = 0.4688（符号）   → 本画布 ≈ 235
#
# **角不是圆弧**：Apple 用的是五次超椭圆（quintic superellipse, n≈5），
# 不是圆角矩形也不是四次 Lamé 曲线。圆弧在「弧→直边」的接点只有 C¹ 连续，
# 和系统 squircle 并排放会看到一道细折痕；超椭圆的曲率处处连续（C∞）。
HIG_TILE = 0.8125        # 块边长 / 画布
HIG_RADIUS = 0.2224      # 角半径 / 块边长
HIG_SYMBOL = 0.4688      # 主符号尺寸 / 画布
SUPER_N = 5.0            # 超椭圆指数（Apple 实测约 5）

# SF Symbols 的「分层渲染」用同一颜色 + 不同不透明度制造景深。
# Apple 的 guidance 是"前三层的层级差不该超过约 2/3 → 1"，
# 这里取三个档：主层不透明、次层 0.72、辅层 0.45。
# 30 多个图标共用这三档，是它们看起来"出自同一位设计师"的关键之一。
LAYER_PRIMARY = 1.0
LAYER_SECONDARY = 0.72
LAYER_TERTIARY = 0.45

# 笔画权重：Apple 建议线宽不小于画布的 2%（501 × 0.02 ≈ 10），
# 且**同一套图标应取同一档**。三档足以覆盖全部图形：
#   重（主形状轮廓/粗构件）= 40
#   中（次要构件、折线）= 26
#   细（装饰/高光线）= 12
STROKE_HEAVY = 40.0
STROKE_MEDIUM = 26.0
STROKE_FINE = 12.0

CANVAS = 501  # 坐标系边长（单位与"设计像素"1:1）
C = 250.5     # 画布中心

TILE = CANVAS * HIG_TILE                 # ≈ 407.06
TILE_R = TILE * HIG_RADIUS               # ≈ 90.48
TILE_HALF = TILE / 2


# ── 颜色 ────────────────────────────────────────────────────────────────────


def srgb_to_linear(c: float) -> float:
    c = min(max(c, 0.0), 1.0)
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def linear_to_srgb(c):
    c = np.clip(c, 0.0, 1.0)
    return np.where(c <= 0.0031308, c * 12.92, 1.055 * np.power(c, 1.0 / 2.4) - 0.055)


def hex_to_linear(h: str) -> tuple[float, float, float]:
    h = h.lstrip("#")
    r, g, b = (int(h[i : i + 2], 16) / 255.0 for i in (0, 2, 4))
    return (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b))


def mix(a: str, b: str, t: float) -> str:
    """按 sRGB 空间线性插值两个十六进制色（t=0 → a，t=1 → b）。返回值仍是十六进制串。"""
    ta, tb = a.lstrip("#"), b.lstrip("#")
    out = []
    for i in (0, 2, 4):
        va, vb = int(ta[i : i + 2], 16), int(tb[i : i + 2], 16)
        out.append(round(va + (vb - va) * t))
    return "#%02X%02X%02X" % tuple(out)


# ── 形状 ────────────────────────────────────────────────────────────────────


@dataclass
class Shape:
    """一个可栅格化 / 可导出 SVG 的基本形状。

    `attrs` 的键与 SVG 属性同名，便于导出；`kind` 决定用哪个几何函数。
    """

    kind: str
    attrs: dict
    # 仅 PDF 导出用：渐变填充时记录的原始色标，供 SVG <linearGradient> 复用
    grad: list | None = None


class Canvas:
    """收集形状并按需栅格化。同一 Canvas 可以被多个色板复用（`for_palette`）。"""

    def __init__(self, shapes: list[Shape] | None = None):
        self.shapes: list[Shape] = list(shapes or [])

    # ── 基本图元 ───────────────────────────────────────────────────────────

    def rrect(self, x0, y0, x1, y1, r, fill, *, grad=None, opacity=1.0, stroke=None, sw=0.0):
        """圆角矩形（可带描边）。`r` 为圆角半径，超过短边一半时自动收敛。"""
        self.shapes.append(
            Shape(
                "rrect",
                dict(x0=x0, y0=y0, x1=x1, y1=y1, r=r, fill=fill, opacity=opacity, stroke=stroke, sw=sw),
                grad,
            )
        )

    def rect(self, x0, y0, x1, y1, fill, **kw):
        self.rrect(x0, y0, x1, y1, 0.0, fill, **kw)

    def circle(self, cx, cy, r, fill, **kw):
        """圆 = 半径相等的圆角矩形（栅格化走同一条超采样路径）。"""
        self.rrect(cx - r, cy - r, cx + r, cy + r, r, fill, **kw)

    def ellipse(self, cx, cy, rx, ry, fill, **kw):
        self.shapes.append(
            Shape(
                "ellipse",
                dict(cx=cx, cy=cy, rx=rx, ry=ry, fill=fill, opacity=kw.get("opacity", 1.0),
                     stroke=kw.get("stroke"), sw=kw.get("sw", 0.0)),
            )
        )

    def ring(self, cx, cy, r_out, r_in, fill, opacity=1.0):
        """圆环（甜甜圈）：外圆减内圆，用于放大镜/光圈一类。"""
        self.shapes.append(
            Shape("ring", dict(cx=cx, cy=cy, r_out=r_out, r_in=r_in, fill=fill, opacity=opacity))
        )

    def sector(self, cx, cy, r, a0, a1, fill, *, r_in=0.0, opacity=1.0, band_inset=0.0):
        """扇形 / 环形扇段。角度用**度**，0° = 正右，顺时针为正（屏幕坐标）。

        `band_inset` 把扇段按半径向内缩（单位），用于做"切开的环"（检索轮的槽口）。
        """
        self.shapes.append(
            Shape(
                "sector",
                dict(cx=cx, cy=cy, r=r, a0=a0, a1=a1, fill=fill, r_in=r_in,
                     opacity=opacity, inset=band_inset),
            )
        )

    def poly(self, pts, fill, *, opacity=1.0, stroke=None, sw=0.0):
        self.shapes.append(
            Shape("poly", dict(pts=list(pts), fill=fill, opacity=opacity, stroke=stroke, sw=sw))
        )

    def stroke(self, pts, color, w, *, cap="round", opacity=1.0):
        """折线（圆头圆角），用于笔画类图形。"""
        self.shapes.append(
            Shape("stroke", dict(pts=list(pts), color=color, w=w, cap=cap, opacity=opacity))
        )

    # ── 渐变 ───────────────────────────────────────────────────────────────

    def vgrad(self, x0, y0, x1, y1, r, stops, *, opacity=1.0, stroke=None, sw=0.0):
        """竖直渐变的圆角矩形。

        `stops` 是 `[(offset, color_or_None), ...]`：颜色写成 `"#RRGGBB"` 时按不透明插值；
        写成 `(hex, alpha)` 二元组时**同时插值 alpha** —— 玻璃高光/内阴影必须靠
        "颜色不变、alpha 渐隐"来做，否则会得到一块硬边白板（首版就是这个 bug）。
        """
        self.shapes.append(
            Shape(
                "rrect",
                dict(x0=x0, y0=y0, x1=x1, y1=y1, r=r, fill=stops[0][1], opacity=opacity,
                     stroke=stroke, sw=sw),
                stops,
            )
        )

    def hgrad(self, x0, y0, x1, y1, r, stops, *, opacity=1.0):
        self.shapes.append(
            Shape(
                "rrect",
                dict(x0=x0, y0=y0, x1=x1, y1=y1, r=r, fill=stops[0][1], opacity=opacity,
                     stroke=None, sw=0.0, horizontal=True),
                stops,
            )
        )

    def squircle(self, cx, cy, half, n=SUPER_N, fill=None, *, grad=None, opacity=1.0,
                 stroke=None, sw=0.0, horizontal=False):
        """Apple 超椭圆（五次，n≈5）。`half` 是**半边长**（块半高/半宽）。

        与 `rrect` 的区别只在角上：`rrect` 是圆弧 + 直边（C¹ 接点），
        `squircle` 是处处曲率连续的超椭圆。应用图标的底板、文件图标的纸页、
        以及需要「像系统图标」的圆角面板都应该用它。
        """
        self.shapes.append(
            Shape(
                "squircle",
                dict(cx=cx, cy=cy, half=half, n=n, fill=fill, opacity=opacity,
                     stroke=stroke, sw=sw, horizontal=horizontal),
                grad,
            )
        )

    def squircle_grad(self, cx, cy, half, stops, *, n=SUPER_N, stroke=None, sw=0.0,
                      opacity=1.0):
        """超椭圆 + 竖直渐变（应用图标底板的标准做法）。"""
        self.squircle(cx, cy, half, n, stops[0][1] if not isinstance(stops[0][1], tuple)
                      else stops[0][1][0], grad=stops, stroke=stroke, sw=sw,
                      opacity=opacity)

    def layer(self, alpha: float, color: str, opacity: float = 1.0) -> str:
        """把「图层不透明度」折算成预乘后的可见不透明度。

        SF Symbols 的 hierarchical 模式用**同一颜色 + 不同不透明度**分出前后层。
        本画布已经在 premultiplied 空间合成，所以直接返回 `(color, alpha*opacity)`
        让 `vgrad` / 形状的 alpha 通道承接即可。
        """
        return (color, alpha * opacity)

    # ── 拟物材质（全套图标共用，保证"同一个世界里的东西"）──────────────────

    def gloss(self, x0, y0, x1, y1, r, *, alpha=0.55, stop=0.55):
        """顶侧玻璃反光：颜色恒白、alpha 渐隐。`stop` 是渐隐结束的比例位置。

        这是整套图标的"材质签名"—— 任何立体感的物件（按钮、球、玻璃、钢块）
        都带这一笔，所以 30 个图标放在一条工具栏上像同一套模具压出来的。
        """
        self.vgrad(
            x0, y0, x1, y0 + (y1 - y0) * stop, r,
            [(0.0, ("#FFFFFF", alpha)), (1.0, ("#FFFFFF", 0.0))],
        )

    def shade(self, x0, y0, x1, y1, r, *, color="#000000", alpha=0.22):
        """底侧内阴影：颜色略深、alpha 向下渐显。"""
        self.vgrad(x0, y0, x1, y1, r, [(0.0, (color, 0.0)), (1.0, (color, alpha))])

    def drop(self, x0, y0, x1, y1, r, *, dy=14, grow=6, alpha=0.28):
        """落在地面上的柔和投影（略向下、略放大）。"""
        self.rrect(x0 - grow, y0 + dy, x1 + grow, y1 + dy, r + grow, "#0A1B33", opacity=alpha)

    def solid(self, x0, y0, x1, y1, r, top, bottom, *, rim=None, shadow="#0A1B33",
              sw=None, gloss_alpha=0.5):
        """一步画出"一块有厚度的拟物板"：投影 → 竖直渐变 → 顶侧反光 → 底侧内阴影。

        绝大多数工具栏图标的底座（按钮、纸片、标签、球）都是这个组合，
        区别只在尺寸、圆角和色板。`sw` 给了就描一圈亮边（金属/塑料的边缘反光）。
        """
        self.drop(x0, y0, x1, y1, r)
        self.vgrad(x0, y0, x1, y1, r, [(0.0, top), (1.0, bottom)],
                   stroke=rim, sw=sw if sw is not None else (0.0 if rim is None else 5.0))
        h = y1 - y0
        if gloss_alpha > 0:
            self.gloss(x0 + h * 0.06, y0 + h * 0.06, x1 - h * 0.06, y0 + h * 0.62,
                       max(r * 0.8, 4), alpha=gloss_alpha)
        self.shade(x0 + h * 0.06, y1 - h * 0.34, x1 - h * 0.06, y1 - h * 0.04,
                   max(r * 0.8, 4), alpha=0.16)

    # ── 栅格化 ─────────────────────────────────────────────────────────────

    def raster(self, size: int, ss: int | None = None) -> np.ndarray:
        """把整个画布栅格化为 `size × size` 的 **premultiplied RGBA（线性光）** 数组。

        几何按**单位坐标**（0..501）计算，所以同一个 `size` 的取值与画布缩放无关；
        `ss`（超采样倍数）只影响边缘质量，不影响任何几何位置。这一点是刻意的：
        初版把几何乘了 `big/CANVAS` 又在单位里再乘一次，图标就被放大了 4 倍并裁切。
        """
        if ss is None:
            ss = 6 if size <= 24 else 4
        big = size * ss
        per_unit = big / CANVAS  # 每设计单位样本数
        # 三者必须在任何遮罩计算之前落定：所有 *_mask / 渐变 / 描边都从这里取量纲。
        _last_big[0], _last_k[0], _last_ss[0] = big, per_unit, ss
        acc = np.zeros((big, big, 4), np.float32)  # premultiplied RGBA，逐层 over 合成

        for shape in self.shapes:
            a = shape.attrs
            if shape.kind == "stroke":
                seg_alpha = _raster_stroke(a, big, per_unit)
                _composite(acc, seg_alpha, a["color"], a.get("opacity", 1.0))
                continue

            mask, _ = _raster_shape(shape, big, per_unit)

            if a.get("stroke") and a.get("sw", 0.0) > 0:
                s = a["sw"]
                if shape.kind == "squircle":
                    inner_mask = _squircle_mask(a["cx"], a["cy"], a["half"] - s, a["n"])
                elif "r" in a:
                    inner_mask = _rrect_mask(
                        a["x0"] + s, a["y0"] + s, a["x1"] - s, a["y1"] - s,
                        max(a["r"] - s, 0.0),
                    )
                else:
                    inner_mask = _ellipse_mask(a["cx"], a["cy"], a["rx"] - s, a["ry"] - s)
                ring_mask = np.clip(mask - inner_mask, 0, 1)
                _composite(acc, ring_mask, a["stroke"], a.get("opacity", 1.0))
                if shape.grad:
                    _composite_gradient(acc, inner_mask, shape, a, big)
                else:
                    _composite(acc, inner_mask, a["fill"], a.get("opacity", 1.0))
                continue

            if shape.grad:
                _composite_gradient(acc, mask, shape, a, big)
            else:
                _composite(acc, mask, a["fill"], a.get("opacity", 1.0))

        # 降采样（在 premultiplied 空间做平均才正确）
        return acc.reshape(size, ss, size, ss, 4).mean(axis=(1, 3))


# ── 遮罩生成 ────────────────────────────────────────────────────────────────


def _grid(big: int, per_unit: float):
    """超采样网格上的**单位坐标**。

    `per_unit` 是"每个设计单位有多少个样本" = `big / CANVAS`。
    注意不是 `ss`：ss 只决定边缘有多细，画布单位范围恒为 0..CANVAS。
    """
    return (np.arange(big, dtype=np.float32) + 0.5) / per_unit


def _rrect_sdf(X, Y, x0, y0, x1, y1, r):
    """圆角矩形的有符号距离（负=内部），单位坐标。"""
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    hx, hy = (x1 - x0) / 2, (y1 - y0) / 2
    r = min(r, hx, hy)
    qx = np.abs(X - cx) - (hx - r)
    qy = np.abs(Y - cy) - (hy - r)
    ax, ay = np.maximum(qx, 0), np.maximum(qy, 0)
    outside = np.sqrt(ax * ax + ay * ay)
    inside = np.minimum(np.maximum(qx, qy), 0)
    return outside + inside - r


def _rrect_mask(x0, y0, x1, y1, r):
    n, per_unit, ss = _last_big[0], _last_k[0], _last_ss[0]
    if x1 <= x0 or y1 <= y0:
        return np.zeros((n, n), np.float32)
    xs = _grid(n, per_unit)
    X, Y = np.meshgrid(xs, xs)
    d = _rrect_sdf(X, Y, x0, y0, x1, y1, r)
    # 距离（单位）→ 覆盖率：1 个单位 × per_unit 个样本 = 屏幕像素数
    return np.clip(0.5 - d * per_unit, 0.0, 1.0)


_last_big = [1]   # 超采样网格边长
_last_k = [1.0]   # 每设计单位样本数 = big / CANVAS
_last_ss = [1.0]  # 超采样倍数（用于描边宽度以外的、以"屏幕像素"计的过渡）


def _ellipse_mask(cx, cy, rx, ry):
    n, per_unit = _last_big[0], _last_k[0]
    xs = _grid(n, per_unit)
    X, Y = np.meshgrid(xs, xs)
    if rx <= 0 or ry <= 0:
        return np.zeros((n, n), np.float32)
    d = np.sqrt(((X - cx) / rx) ** 2 + ((Y - cy) / ry) ** 2)
    # d=1 是边界；min 半径把归一化距离换回单位距离
    return np.clip(0.5 - (d - 1.0) * min(rx, ry) * per_unit, 0.0, 1.0)


def _squircle_mask(cx, cy, half, n):
    """超椭圆 |x/a|ⁿ + |y/a|ⁿ = 1 的遮罩。

    用「归一化半径」r = (|x/a|ⁿ + |y/a|ⁿ)^(1/n) 做抗锯齿：r=1 是边界，
    内部 r<1。过渡宽度换算回单位后与距离场一致，所以边缘质量和 rrect 相同。

    为什么不用 `_rrect_sdf` 近似：五次超椭圆的角部曲率变化很慢，
    用圆弧近似会在"看起来没问题"的尺寸上悄悄留下一点方肩 —— 这正是
    Apple 图标和"手搓圆角矩形"在视觉上最大的区别。
    """
    big, per_unit = _last_big[0], _last_k[0]
    xs = _grid(big, per_unit)
    X, Y = np.meshgrid(xs, xs)
    ux = np.abs(X - cx) / max(half, 1e-6)
    uy = np.abs(Y - cy) / max(half, 1e-6)
    r = (ux ** n + uy ** n) ** (1.0 / n)
    # 把归一化差(r-1)换成"单位距离"：半径方向上一个归一化单位 ≈ half 个单位
    return np.clip(0.5 - (r - 1.0) * half * per_unit, 0.0, 1.0)


def _raster_shape(shape: Shape, big: int, per_unit: float):
    a = shape.attrs
    kind = shape.kind
    if kind == "rrect":
        return _rrect_mask(a["x0"], a["y0"], a["x1"], a["y1"], a["r"]), None
    if kind == "squircle":
        return _squircle_mask(a["cx"], a["cy"], a["half"], a["n"]), None
    if kind == "ellipse":
        return _ellipse_mask(a["cx"], a["cy"], a["rx"], a["ry"]), None
    if kind == "ring":
        m = _ellipse_mask(a["cx"], a["cy"], a["r_out"], a["r_out"])
        i = _ellipse_mask(a["cx"], a["cy"], a["r_in"], a["r_in"])
        return np.clip(m - i, 0, 1), None
    if kind == "sector":
        return _sector_mask(a, big, per_unit), None
    if kind == "poly":
        return _poly_mask(a["pts"], big, per_unit), None
    raise ValueError(f"unknown shape {kind}")


def _sector_mask(a, big, per_unit):
    """扇/环扇：极坐标判定，边缘 1 采样过渡（单位坐标）。"""
    n = big
    xs = _grid(n, per_unit)
    X, Y = np.meshgrid(xs, xs)
    dx, dy = X - a["cx"], Y - a["cy"]
    r = np.sqrt(dx * dx + dy * dy)
    ang = (np.degrees(np.arctan2(dy, dx)) + 360.0) % 360.0
    a0, a1 = a["a0"] % 360.0, a["a1"] % 360.0
    r_out = a["r"] - a.get("inset", 0.0)
    r_in = a["r_in"]
    m_r = np.clip((r_out - r) * per_unit + 0.5, 0, 1) * np.clip((r - r_in) * per_unit + 0.5, 0, 1)
    span = (a1 - a0) % 360.0 or 360.0
    rel = (ang - a0) % 360.0
    if span >= 360.0:
        m_a = np.ones_like(rel)
    else:
        # 角向的"像素"宽度 = r·dθ，所以乘 r 才是等宽的过渡
        m_a = np.clip((span - rel) * (np.pi * np.maximum(r, 1e-3) / 180.0) * per_unit + 0.5, 0, 1)
    return (m_r * m_a).astype(np.float32)


def _poly_mask(pts, big, per_unit):
    """偶奇规则的多边形填充（像素中心采样）。"""
    n = big
    xs = _grid(n, per_unit)
    X, Y = np.meshgrid(xs, xs)
    inside = np.zeros((n, n), bool)
    for i in range(len(pts)):
        x0, y0 = pts[i]
        x1, y1 = pts[(i + 1) % len(pts)]
        if y0 == y1:
            continue
        cond = ((y0 > Y) != (y1 > Y)) & (X < (x1 - x0) * (Y - y0) / (y1 - y0) + x0)
        inside ^= cond
    return inside.astype(np.float32)


def _raster_stroke(a, big, per_unit):
    """折线：用距离场算圆头笔画（比画粗线再布尔更准）。单位坐标。"""
    n = big
    xs = _grid(n, per_unit)
    X, Y = np.meshgrid(xs, xs)
    pts = a["pts"]
    half = a["w"] / 2.0
    d = np.full((n, n), 1e9, np.float32)
    for i in range(len(pts) - 1):
        x0, y0 = pts[i]
        x1, y1 = pts[i + 1]
        vx, vy = x1 - x0, y1 - y0
        L2 = vx * vx + vy * vy
        if L2 == 0:
            t = np.zeros_like(X)
        else:
            t = np.clip(((X - x0) * vx + (Y - y0) * vy) / L2, 0, 1)
        px = x0 + t * vx
        py = y0 + t * vy
        d = np.minimum(d, np.sqrt((X - px) ** 2 + (Y - py) ** 2))
    return np.clip((half - d) * per_unit + 0.5, 0, 1)


# ── 合成 ────────────────────────────────────────────────────────────────────


def _composite(acc, mask, color: str, opacity: float = 1.0):
    """premultiplied 的 over 合成：`acc = src + acc·(1−a)`。"""
    if color is None:
        return
    rgb = hex_to_linear(color)
    a = (mask * opacity)[..., None].astype(np.float32)
    # RGB 也必须乘 a —— 否则半透明色会被"加"成全不透明（白色高光变白板）。
    source = np.concatenate(
        [np.broadcast_to(np.array(rgb, np.float32), mask.shape + (3,)) * a, a], axis=-1
    )
    acc *= 1.0 - a
    acc += source


def _split_stop(stop) -> tuple[float, tuple[float, float, float], float]:
    """把 `(offset, "#RRGGBB")` 或 `(offset, ("#RRGGBB", alpha))` 归一成 (offset, rgb, alpha)。"""
    off, col = stop
    alpha = 1.0
    if isinstance(col, tuple):
        col, alpha = col
    return off, hex_to_linear(col), float(alpha)


def _grad_columns(stops, a, big):
    """逐样本列计算竖直渐变：**颜色与 alpha 都在线性光里插值**。

    几何在单位坐标，所以与输出尺寸无关。返回 (rgb 图, alpha 列)。
    """
    # 渐变范围：rrect 用 y0/y1，squircle 用 cy±half（两种形状共用同一套渐变代码）
    if "y0" in a:
        y0, y1 = a["y0"], a["y1"]
    else:
        y0, y1 = a["cy"] - a["half"], a["cy"] + a["half"]
    ys = _grid(big, _last_k[0])
    t = np.clip((ys - y0) / max(y1 - y0, 1e-6), 0, 1)
    parts = [_split_stop(s) for s in stops]
    offs = [p[0] for p in parts]
    cols = np.array([p[1] for p in parts], np.float32)
    alphas = np.array([p[2] for p in parts], np.float32)
    lin = np.zeros((big, 3), np.float32)
    for ch in range(3):
        lin[:, ch] = np.interp(t, offs, cols[:, ch])
    col_alpha = np.interp(t, offs, alphas).astype(np.float32)
    return np.broadcast_to(lin[:, None, :], (big, big, 3)).copy(), col_alpha[:, None]


def _grad_premul(cols, col_alpha, mask, opacity):
    alpha = mask * col_alpha * opacity
    alpha3 = alpha[..., None].astype(np.float32)
    return np.concatenate([cols * alpha3, alpha3], axis=-1), alpha3


def _composite_gradient(acc, mask, shape: Shape, a, big):
    cols, col_alpha = _grad_columns(shape.grad, a, big)
    prem, alpha3 = _grad_premul(cols, col_alpha, mask, a.get("opacity", 1.0))
    acc *= 1.0 - alpha3
    acc += prem


def _apply_gradient(acc, inner_mask, shape, a, big):
    """描边填充路径用：只在内轮廓上铺渐变。"""
    cols, col_alpha = _grad_columns(shape.grad, a, big)
    prem, alpha3 = _grad_premul(cols, col_alpha, inner_mask, a.get("opacity", 1.0))
    acc *= 1.0 - alpha3
    acc += prem


# ── 导出 ────────────────────────────────────────────────────────────────────


def to_png(acc: np.ndarray, size: int) -> "Image.Image":
    from PIL import Image

    a = acc[..., 3:4]
    rgb = acc[..., :3]
    # premultiplied → straight
    straight = np.where(a > 1e-6, rgb / np.maximum(a, 1e-6), 0.0)
    out = np.concatenate([linear_to_srgb(straight), linear_to_srgb(a)], axis=-1)
    arr = np.clip(np.round(out * 255.0), 0, 255).astype(np.uint8)
    return Image.fromarray(arr, "RGBA")


def svg_defs_and_body(canvas: Canvas) -> tuple[str, str]:
    """把形状翻译成 SVG。渐变去重编号，保证与 PNG 同一份几何。"""
    defs: list[str] = []
    body: list[str] = []
    gid = 0
    for sh in canvas.shapes:
        a = sh.attrs
        op = a.get("opacity", 1.0)
        op_attr = f' opacity="{op:g}"' if op != 1.0 else ""
        if sh.kind == "rrect":
            fill = a["fill"]
            if sh.grad:
                gid += 1
                name = f"g{gid}"
                stops = ""
                for off, col in sh.grad:
                    sa = 1.0
                    if isinstance(col, tuple):
                        col, sa = col
                    op = "" if sa >= 1.0 else f' stop-opacity="{sa:g}"'
                    stops += f'<stop offset="{off:g}" stop-color="{col}"{op}/>'
                if isinstance(fill, tuple):
                    fill = fill[0]
                x1x2 = (
                    'x1="0" y1="0" x2="0" y2="1"' if not a.get("horizontal")
                    else 'x1="0" y1="0" x2="1" y2="0"'
                )
                defs.append(f'<linearGradient id="{name}" {x1x2}>{stops}</linearGradient>')
                fill = f"url(#{name})"
            if isinstance(fill, tuple):  # 非渐变的 fill 也允许写成 (hex, alpha)
                fill = fill[0]
            stroke = f' stroke="{a["stroke"]}" stroke-width="{a["sw"]:g}"' if a.get("stroke") else ""
            body.append(
                f'<rect x="{a["x0"]:g}" y="{a["y0"]:g}" width="{a["x1"]-a["x0"]:g}" '
                f'height="{a["y1"]-a["y0"]:g}" rx="{a["r"]:g}" fill="{fill}"{stroke}{op_attr}/>'
            )
        elif sh.kind == "squircle":
            fill = a["fill"]
            if sh.grad:
                gid += 1
                name = f"g{gid}"
                stops = ""
                for off, col in sh.grad:
                    sa = 1.0
                    if isinstance(col, tuple):
                        col, sa = col
                    op = "" if sa >= 1.0 else f' stop-opacity="{sa:g}"'
                    stops += f'<stop offset="{off:g}" stop-color="{col}"{op}/>'
                if isinstance(fill, tuple):
                    fill = fill[0]
                x1x2 = (
                    'x1="0" y1="0" x2="0" y2="1"' if not a.get("horizontal")
                    else 'x1="0" y1="0" x2="1" y2="0"'
                )
                defs.append(f'<linearGradient id="{name}" {x1x2}>{stops}</linearGradient>')
                fill = f"url(#{name})"
            if isinstance(fill, tuple):
                fill = fill[0]
            stroke = f' stroke="{a["stroke"]}" stroke-width="{a["sw"]:g}"' if a.get("stroke") else ""
            body.append(
                f'<path d="{_squircle_path(a["cx"], a["cy"], a["half"], a["n"])}" '
                f'fill="{fill}"{stroke}{op_attr}/>'
            )
        elif sh.kind == "ellipse":
            stroke = f' stroke="{a["stroke"]}" stroke-width="{a["sw"]:g}"' if a.get("stroke") else ""
            body.append(
                f'<ellipse cx="{a["cx"]:g}" cy="{a["cy"]:g}" rx="{a["rx"]:g}" ry="{a["ry"]:g}" '
                f'fill="{a["fill"]}"{stroke}{op_attr}/>'
            )
        elif sh.kind == "ring":
            body.append(
                f'<path d="M {a["cx"]+a["r_out"]:g} {a["cy"]:g} '
                f'A {a["r_out"]:g} {a["r_out"]:g} 0 1 0 {a["cx"]-a["r_out"]:g} {a["cy"]:g} '
                f'A {a["r_out"]:g} {a["r_out"]:g} 0 1 0 {a["cx"]+a["r_out"]:g} {a["cy"]:g} Z '
                f'M {a["cx"]+a["r_in"]:g} {a["cy"]:g} '
                f'A {a["r_in"]:g} {a["r_in"]:g} 0 1 1 {a["cx"]-a["r_in"]:g} {a["cy"]:g} '
                f'A {a["r_in"]:g} {a["r_in"]:g} 0 1 1 {a["cx"]+a["r_in"]:g} {a["cy"]:g} Z" '
                f'fill="{a["fill"]}" fill-rule="evenodd"{op_attr}/>'
            )
        elif sh.kind == "sector":
            body.append(_sector_svg(a, op_attr))
        elif sh.kind == "poly":
            pts = " ".join(f"{x:g},{y:g}" for x, y in a["pts"])
            body.append(f'<polygon points="{pts}" fill="{a["fill"]}"{op_attr}/>')
        elif sh.kind == "stroke":
            pts = " ".join(f"{x:g},{y:g}" for x, y in a["pts"])
            body.append(
                f'<polyline points="{pts}" fill="none" stroke="{a["color"]}" '
                f'stroke-width="{a["w"]:g}" stroke-linecap="{a["cap"]}" '
                f'stroke-linejoin="round"{op_attr}/>'
            )
    return "\n".join(defs), "\n".join(body)


def _squircle_path(cx, cy, half, n, segments=180):
    """超椭圆的多段折线路径（SVG 没有原生超椭圆）。

    180 段对 501 单位的画布足够：在放大到 1024 px 时，单段的最大偏差
    仍在 0.1 px 量级，肉眼不可见。
    """
    pts = []
    for i in range(segments):
        t = 2 * math.pi * i / segments
        ct, st = math.cos(t), math.sin(t)
        # 参数化超椭圆：x = a·sgn(cos)·|cos|^(2/n)，y 同理
        x = half * math.copysign(abs(ct) ** (2.0 / n), ct)
        y = half * math.copysign(abs(st) ** (2.0 / n), st)
        pts.append((cx + x, cy + y))
    d = "M " + " L ".join(f"{x:.2f} {y:.2f}" for x, y in pts) + " Z"
    return d


def _polar(cx, cy, r, ang):
    a = math.radians(ang)
    return cx + r * math.cos(a), cy + r * math.sin(a)


def _sector_svg(a, op_attr):
    r_out = a["r"] - a.get("inset", 0.0)
    r_in = a["r_in"]
    x0, y0 = _polar(a["cx"], a["cy"], r_out, a["a0"])
    x1, y1 = _polar(a["cx"], a["cy"], r_out, a["a1"])
    span = (a["a1"] - a["a0"]) % 360.0 or 360.0
    large = 1 if span > 180 else 0
    if r_in <= 0:
        d = f"M {a['cx']:g} {a['cy']:g} L {x0:g} {y0:g} A {r_out:g} {r_out:g} 0 {large} 1 {x1:g} {y1:g} Z"
    else:
        xi0, yi0 = _polar(a["cx"], a["cy"], r_in, a["a1"])
        xi1, yi1 = _polar(a["cx"], a["cy"], r_in, a["a0"])
        d = (
            f"M {x0:g} {y0:g} A {r_out:g} {r_out:g} 0 {large} 1 {x1:g} {y1:g} "
            f"L {xi0:g} {yi0:g} A {r_in:g} {r_in:g} 0 {large} 0 {xi1:g} {yi1:g} Z"
        )
    return f'<path d="{d}" fill="{a["fill"]}"{op_attr}/>'


def make_svg(canvas: Canvas, title: str = "") -> str:
    defs, body = svg_defs_and_body(canvas)
    label = f"<title>{title}</title>" if title else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CANVAS} {CANVAS}" '
        f'width="64" height="64">{label}<defs>\n{defs}\n</defs>\n{body}\n</svg>\n'
    )
