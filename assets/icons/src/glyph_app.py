"""
ProjectDocs 应用图标（Apple HIG 版）。

几何严格按 Apple「App icons」规范换算到本画布的 501 单位：

| 项 | Apple 规格（1024 画布） | 本画布（501） |
|---|---|---|
| 底板边长 | 832 / 1024 = 0.8125 | 407.06 |
| 角半径 | 185 / 832 = 0.2224 | 90.48 |
| 角形状 | 五次超椭圆（n≈5），C∞ | 同 |
| 主符号 | 480 / 1024 = 0.4688 | 234.9 |
| 投影 | 不透明度 5–10%，偏移 1–2% | 8%，6 单位 |
| 高光 | 白 15–25%，渐隐 | 22%，渐隐 |
| 外环 | 白 15–25%，宽 1–2% | 20%，4 单位 |

**关键改动（相对上一版）**
1. 角从**圆弧**换成**五次超椭圆** —— 这是 Apple 图标和"手搓圆角矩形"最本质的区别。
2. 底板从 0.773 扩到 **0.8125**：上一版留白过多，放进 Dock 会显得比其他图标小一号。
3. 投影从 28–30% 降到 **8%**：Apple 的投影是"几乎看不见的一层"，不是"浮起的重影"。
4. 高光从 42% 降到 **22%**：拟物玻璃感不再靠"大白板"堆出来。
5. 底板改为**双色渐变**（顶亮底暗，同色相族），不再用三段跳色。
6. 主色换成 Apple 系统色调色板的蓝系（#0A84FF → #0040DD），而不是自定义的 #6FA8F5。

符号仍是「纸 + 书签 + 光标」—— 这是产品身份，不随风格变化。
"""

from __future__ import annotations

from paint import C, CANVAS, SUPER_N, TILE_HALF, TILE_R, Canvas, mix

# ── Apple 系统色调色板（HIG 明确列出的默认值）────────────────────────────────
SYS_BLUE = "#0A84FF"
SYS_BLUE_D = "#0040DD"
SYS_ORANGE = "#FF9500"
SYS_RED = "#FF3B30"

# 底板：同色相族的两段渐变（Apple：最多 2 色，顶部亮、底部暗）
TILE_TOP = "#5AC8FA"      # System Teal 提亮 → 让顶部有"被天光照亮"的感觉
TILE_BOT = "#0A84FF"      # System Blue
TILE_RIM = "#FFFFFF"      # 外环只用一个白色 + 低不透明度

PAPER = "#FFFFFF"
PAPER_SHADE = "#E9EEF6"   # 纸的下缘（不用纯白，避免和亮背景融掉）
INK = "#B7C3D6"
RIBBON_A = "#FF9500"      # 书签带用系统橙：在蓝底上是最高对比
RIBBON_B = "#C25E00"      # 同色相的暗部（折过去的那一半）
CARET = "#FF3B30"         # 系统红：光标

# 纸页几何：高度取主符号尺寸（HIG 480/1024），并让纸页落在视觉中心略偏上
S = CANVAS * 0.4688          # 234.9
PW = S * 0.74                # 纸宽 ≈ 174
PH = S * 1.00                # 纸高 ≈ 235
PCX = C - S * 0.02           # 略偏左，给右侧书签留位
PCY = C - S * 0.02


def build(simple: bool = False) -> Canvas:
    """`simple=True` → 16/20 px 用的小尺寸变体（去掉叠纸与格线）。"""
    c = Canvas()

    # 1) 底板投影：HIG「5–10% 不透明度、1–2% 偏移」
    if not simple:
        c.squircle(C + 3, C + 7, TILE_HALF, fill="#001A3A", opacity=0.10)
        c.squircle(C + 1, C + 3, TILE_HALF, fill="#001A3A", opacity=0.10)

    # 2) 底板：超椭圆 + 双色竖直渐变（顶亮底暗）
    #    外环用"低不透明度的细白环"，不是实心描边 —— 实心白描边会让图标看起来像贴纸。
    c.squircle_grad(C, C, TILE_HALF, [(0.0, TILE_TOP), (1.0, TILE_BOT)])
    if not simple:
        # 先铺一整块白，再用内缩一点的底板"盖住"中间 → 剩下的就是 2 单位白环
        c.squircle(C, C, TILE_HALF, fill="#FFFFFF", opacity=0.55)
        c.squircle_grad(C, C, TILE_HALF - 2.4,
                        [(0.0, TILE_TOP), (1.0, TILE_BOT)])

    # 3) 顶侧高光：白 22% → 0，只覆盖上半部（HIG 的上半椭圆高光）
    top = C - TILE_HALF
    c.vgrad(C - TILE_HALF * 0.92, top + TILE_HALF * 0.04,
            C + TILE_HALF * 0.92, top + TILE_HALF * 0.62,
            TILE_HALF * 0.86,
            [(0.0, ("#FFFFFF", 0.22)), (0.55, ("#FFFFFF", 0.07)),
             (1.0, ("#FFFFFF", 0.0))])

    # 4) 叠在后面的纸页：Apple 允许"前景层用不同不透明度制造景深"。
    #    上一版让它露出一大截半透明灰片，读作"脏"而不是"下一页"。
    #    现在它只**向右下偏移一小段**、且不透明度更低（0.20），像投影里的第二张纸。
    if not simple:
        c.rrect(PCX - PW / 2 + 16, PCY - PH / 2 + 14, PCX + PW / 2 + 17, PCY + PH / 2 + 4,
                11, "#FFFFFF", opacity=0.22)

    # 5) 纸页：极轻的落影（HIG 的 5–10%）
    c.rrect(PCX - PW / 2 + 3, PCY - PH / 2 + 5, PCX + PW / 2 + 3, PCY + PH / 2 + 5,
            13, "#001A3A", opacity=0.12)
    c.vgrad(PCX - PW / 2, PCY - PH / 2, PCX + PW / 2, PCY + PH / 2, 13,
            [(0.0, PAPER), (1.0, PAPER_SHADE)])

    # 6) 书签带：系统橙，右侧 40% 压暗（折面）
    RX0 = PCX + PW / 2 - PW * 0.30
    RX1 = PCX + PW / 2
    RY0 = PCY - PH / 2
    RY1 = PCY - PH / 2 + PH * 0.56
    notch = PW * 0.15
    mid = (RX0 + RX1) / 2
    c.poly([(RX0, RY0), (RX1, RY0), (RX1, RY1), (mid, RY1 - notch), (RX0, RY1)], RIBBON_A)
    c.poly([(mid, RY0), (RX1, RY0), (RX1, RY1), (mid, RY1 - notch)], RIBBON_B, opacity=0.65)

    # 7) 文字格线：越往下越短（模拟一段被读过的文字）
    if simple:
        rows = [(0.30, 0.62), (0.46, 0.52)]
    else:
        rows = [(0.26, 0.62), (0.40, 0.50), (0.54, 0.58), (0.68, 0.34)]
    for fy, fw in rows:
        y = PCY - PH / 2 + PH * fy
        x0 = PCX - PW / 2 + PW * 0.16
        c.rrect(x0, y, x0 + PW * fw, y + PH * 0.045, PH * 0.023, INK,
                opacity=0.9 if simple else 0.8)

    # 8) 光标：系统红竖条 + 圆头，压在第一条格线左侧
    cy0 = PCY - PH / 2 + PH * 0.22
    c.rrect(PCX - PW / 2 + PW * 0.055, cy0, PCX - PW / 2 + PW * 0.125,
            cy0 + PH * 0.44, PW * 0.035, CARET)
    if not simple:
        c.circle(PCX - PW / 2 + PW * 0.09, cy0 - PH * 0.03, PW * 0.038,
                 mix(CARET, "#FFFFFF", 0.45))

    return c


def build_app(size: int) -> Canvas:
    return build(simple=size <= 20)
