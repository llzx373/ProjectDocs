"""
ProjectDocs 文件关联图标（Apple HIG 版）。

与应用图标的关系（Apple 的"同一 App 的两个图标"该怎么分工）
----------------------------------------------------------
* **同一身份**：纸页 + 橙色书签带 + 红色光标，一眼认出"这是同一个产品能打开的文件"。
* **不同角色**：应用图标是**超椭圆底板**（可执行程序），文件图标是**裸纸页**（数据）。
  macOS 的惯例正是如此：App 图标有底板（系统还会再加一层 squircle 遮罩），
  文档图标没有底板，只有纸。


按 HIG 收紧的地方
----------------
* 主符号占画布 **0.4688**（同 App 的 480/1024），不是"铺满"；
* 折角、格线、纸边全部改成**大字号也干净**的粗细（最细 12 单位 ≈ 2.4% 画布）；
* 阴影 10%（HIG 的 5–10%），不再用 22% 的"重影"；
* 颜色只用系统色：纸=白、格线=淡蓝灰、书签=System Orange、光标=System Red。

小尺寸（≤20 px）简化：去掉折角与第三条格线，格线加粗 —— HIG 的
「remove fine details for small sizes」。
"""

from __future__ import annotations

from paint import CANVAS, Canvas

# ── Apple 系统色 ────────────────────────────────────────────────────────────
SYS_ORANGE = "#FF9500"
SYS_ORANGE_D = "#C25E00"
SYS_RED = "#FF3B30"
PAPER = "#FFFFFF"
PAPER_SHADE = "#E9EEF6"
FOLD = "#DCE6F4"
INK = "#B7C3D6"
EDGE = "#C8D4E6"

S = CANVAS * 0.4688          # 主符号尺寸（与 App 图标一致）
PW = S * 0.76                # 纸宽
PH = S * 1.06                # 文件图标比 App 里的纸略高（没有底板，需要占满视觉高度）
CX, CY = CANVAS / 2, CANVAS / 2


def build_doc(size: int = 256) -> Canvas:
    simple = size <= 20
    c = Canvas()

    x0, y0 = CX - PW / 2, CY - PH / 2
    x1, y1 = CX + PW / 2, CY + PH / 2
    r = PW * 0.09

    # 1) 投影（HIG：5–10%）
    c.rrect(x0 + 4, y0 + 6, x1 + 4, y1 + 6, r, "#001A3A", opacity=0.10)

    # 2) 纸页
    c.vgrad(x0, y0, x1, y1, r, [(0.0, PAPER), (1.0, PAPER_SHADE)],
            stroke=None if simple else EDGE, sw=0 if simple else 5)

    # 3) 右上折角
    if not simple:
        f = PW * 0.30
        c.poly([(x1 - f, y0), (x1, y0 + f), (x1 - f, y0 + f)], FOLD)
        c.poly([(x1 - f, y0), (x1, y0 + f), (x1 - f, y0)], "#B9C8DE")
        c.stroke([(x1 - f, y0 + 3), (x1 - f, y0 + f), (x1 - 3, y0 + f)], EDGE, 5)

    # 4) 书签带（系统橙，右侧折面压暗）
    RX0 = x1 - PW * 0.34
    RY0 = y0
    RY1 = y0 + PH * 0.46
    mid = (RX0 + x1) / 2
    notch = PW * 0.15
    c.poly([(RX0, RY0), (x1, RY0), (x1, RY1), (mid, RY1 - notch), (RX0, RY1)],
           SYS_ORANGE)
    c.poly([(mid, RY0), (x1, RY0), (x1, RY1), (mid, RY1 - notch)],
           SYS_ORANGE_D, opacity=0.65)

    # 5) 格线
    if simple:
        rows = [(0.34, 0.60), (0.56, 0.44)]
        thick = PH * 0.062
    else:
        rows = [(0.30, 0.60), (0.46, 0.46), (0.62, 0.56), (0.78, 0.30)]
        thick = PH * 0.042
    for fy, fw in rows:
        yy = y0 + PH * fy
        xl = x0 + PW * 0.18
        c.rrect(xl, yy, xl + PW * fw, yy + thick, thick / 2, INK, opacity=0.85)

    # 6) 光标（系统红）
    cy0 = y0 + PH * 0.25
    cw = PW * 0.075
    c.rrect(x0 + PW * 0.075, cy0, x0 + PW * 0.075 + cw, cy0 + PH * 0.40,
            cw * 0.5, SYS_RED)

    return c
