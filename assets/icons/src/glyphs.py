"""
ProjectDocs 工具栏图标（30 个），多色彩拟物风格。

统一规则（所有图标共用，所以它们在一条工具栏上是一套东西）
------------------------------------------------------------
1. **画布 501×501 单位**，内容安全区 `[70, 431]`（即 16 px 下 2–14 的整数格）。
   外圈留白是为了 16 px 下笔画不贴边糊掉。
2. **主色有语义，不是装饰**：

   | 色 | 语义 | 例子 |
   |---|---|---|
   | 蓝 `#007ACC` / `#2F7BD9` | 主操作 / 文件结构 / 导航 | 新建、打开、文件树 |
   | 绿 `#2ECC71` | 成功、保存、已检查 | 保存、任务完成、勾选 |
   | 红 `#E74C3C` | 破坏性、错误、停止 | 关闭、删除、停止 |
   | 橙 `#FF8A24` | 注意、进行中、当前焦点 | 未保存点、加载、光标 |
   | 紫 `#8E6BE0` | 变换 / 视图 | 缩放、重排、主题 |
   | 黄 `#FFC53D` | 数据 / 替换 / 星标 | 替换、收藏 |
   | 钢灰 `#8A94A6` | 工具 / 中性器件（放大镜、倒带、终端） | 查找、撤销、终端 |

3. **材质签名**：所有"有厚度"的物件走 `Canvas.solid()`
   （地面投影 → 竖直渐变 → 顶侧玻璃反光 → 底侧内阴影）。
   所以图标即便形状不同，反光方向和边缘亮度是一致的。
4. **每格可单独辨认**：16 px 下最细笔画 ≥ 20 单位（≈0.64 px），主形状占安全区的 60% 以上。
   细节（高光、纹理）允许在小尺寸消失，但**主干形状必须在**。

命名用 `kebab-case`，见 `ICONS` 表（`export.py` 用它决定导出文件名与分组）。
"""

from __future__ import annotations

from paint import Canvas, mix


# ── 主色板 ──────────────────────────────────────────────────────────────────
#
# **已整体切换到 Apple 系统色调色板**（HIG「App icons」列出的默认值）。
# 上一版用的是自定义色（#2F7BD9 / #2ECC71 …），各自看没问题，但放在一起会
# 呈现出"三个不同设计师"的味道：饱和度和明度不在同一个档位上。
# 系统色是同一套经过对比度与色彩管理校准的取值，混用它们天然更协调。
#
# 语义保持不变（见模块 docstring）：蓝=主操作、绿=成功、红=破坏性、
# 橙=进行中/焦点、紫=变换、黄=数据、灰=中性器件。
SYS_BLUE = "#007AFF"
SYS_INDIGO = "#5856D6"
SYS_PURPLE = "#AF52DE"
SYS_PINK = "#FF2D55"
SYS_RED = "#FF3B30"
SYS_ORANGE = "#FF9500"
SYS_YELLOW = "#FFCC00"
SYS_GREEN = "#34C759"
SYS_TEAL = "#5AC8FA"
SYS_GRAY = "#8E8E93"

# 每个系统色配一个"同色相暗部"，用于渐变的下半段与折面。
# Apple 的做法是同一色相降明度（不是加黑），所以这里用 HLS 降明度而不是 mix 到黑色。
BLUE_D = "#0055CC"
BLUE = SYS_BLUE
BLUE_L = "#5AC8FA"
GREEN_D = "#1E9E45"
GREEN = SYS_GREEN
RED_D = "#C4271D"
RED = SYS_RED
ORANGE = SYS_ORANGE
ORANGE_D = "#C26A00"
PURPLE = SYS_PURPLE
PURPLE_D = "#7A32A8"
YELLOW = SYS_YELLOW
YELLOW_D = "#C79E00"
STEEL_D = "#6C6C72"
STEEL = SYS_GRAY
STEEL_L = "#C7C7CC"
PAPER = "#FFFFFF"
INK = "#3A3A3C"
WHITE = "#FFFFFF"


# ════════════════════════════════════════════════════════════════════════════
# 文件与编辑
# ════════════════════════════════════════════════════════════════════════════


def new_file() -> Canvas:
    """新建：一张白纸 + 左上角折角 + 绿色"+"徽章（新事物的绿，不用蓝）。"""
    c = Canvas()
    # 纸张（与文件关联图标同一形状，保证"图标语言"内外一致）
    c.drop(126, 84, 364, 418, 22, dy=12, grow=5, alpha=0.26)
    c.vgrad(118, 76, 356, 410, 22, [(0.0, WHITE), (1.0, PAPER)], stroke="#D1D1D6", sw=5)
    # 折角：右上角逐出一个小三角，下缘压暗
    c.poly([(300, 76), (356, 132), (300, 132)], "#F2F2F7")
    c.stroke([(300, 78), (300, 130), (354, 130)], "#D1D1D6", 5)
    # 正文格线
    for y, x1 in ((190, 300), (238, 316), (286, 282), (334, 306)):
        c.rrect(156, y, x1, y + 14, 7, "#D1D1D6", opacity=0.85)
    # 绿色 + 徽章
    c.circle(352, 352, 92, "#0A1B33", opacity=0.30)  # 徽章投影（先画在下面）
    c.circle(352, 346, 88, "#1E9E45")
    c.vgrad(264, 258, 440, 434, 88, [(0.0, "#5CE39A"), (1.0, "#1E9E45")],
            stroke="#16803C", sw=6)
    c.gloss(272, 264, 432, 350, 70, alpha=0.5)
    c.rrect(336, 306, 368, 386, 16, WHITE)
    c.rrect(306, 336, 398, 368, 16, WHITE)
    return c


def open_file() -> Canvas:
    """打开：磨砂黄的文件夹（经典的"文件系统"色），带一道纸页探出。"""
    c = Canvas()
    # 后盖（含标签）
    c.drop(74, 150, 428, 400, 26, dy=12, alpha=0.28)
    c.poly([(92, 206), (92, 156), (206, 156), (240, 196), (240, 206)], "#E8A317")
    c.vgrad(80, 150, 420, 398, 28, [(0.0, "#FFD60A"), (1.0, "#E8A317")],
            stroke="#A97600", sw=5)
    # 纸页：从文件夹里探出的一角
    c.poly([(128, 250), (300, 250), (300, 320), (128, 320)], PAPER, opacity=0.0)
    c.rrect(132, 190, 356, 322, 12, PAPER)
    c.rrect(132, 190, 356, 322, 12, "#0A1B33", opacity=0.0)
    for y, x1 in ((214, 318), (250, 288), (286, 306)):
        c.rrect(160, y, x1, y + 12, 6, "#D1D1D6", opacity=0.9)
    # 前盖：略微前倾的梯形，形成"张嘴"的立体感
    c.poly([(80, 250), (420, 250), (446, 404), (54, 404)], "#0A1B33", opacity=0.22)
    c.poly([(84, 244), (416, 244), (440, 396), (60, 396)], "#FFD60A")
    c.poly([(84, 244), (416, 244), (424, 300), (76, 300)], "#FFE58C")
    c.stroke([(84, 246), (416, 246)], "#FFF3C0", 7)
    return c


def save_file() -> Canvas:
    """保存：绿色**软盘**（"存盘"最无歧义的符号）+ 白色标签纸 + 顶部快门。

    首版画成"纸压进绿托盘"，结果看起来像**打印机**（纸从上方送入）。
    软盘虽然是个"过时物件"，但在工具栏语境里它= 保存，零歧义；同时用
    绿到深绿的竖直渐变 + 顶侧反光交代厚度，符合本套的拟物语言。
    """
    c = Canvas()
    c.drop(78, 82, 424, 424, 30, dy=13, alpha=0.30)
    c.vgrad(70, 74, 416, 416, 30, [(0.0, "#5CE39A"), (0.55, "#34C759"), (1.0, "#1E9E45")],
            stroke="#16803C", sw=6)
    c.gloss(82, 84, 404, 230, 22, alpha=0.42)
    # 上方的快门（软盘右上角的金属片）
    c.rrect(228, 74, 372, 168, 14, "#E6EDF5")
    c.rrect(228, 74, 372, 168, 14, "#0A1B33", opacity=0.0)
    c.rrect(250, 74, 302, 168, 12, "#C7C7CC")
    # 白色标签纸（下方，带一行"内容"）
    c.rrect(122, 224, 364, 416, 16, "#FFFFFF")
    c.rrect(122, 224, 364, 416, 16, "#0A1B33", opacity=0.0)
    c.rrect(150, 258, 336, 284, 10, "#AEAEB2")
    c.rrect(150, 302, 300, 328, 10, "#D1D1D6")
    # 标签纸的顶边阴影，让它"嵌进"壳体
    c.rrect(122, 224, 364, 240, 10, "#0A1B33", opacity=0.18)
    return c


def close_file() -> Canvas:
    """关闭：灰调纸张 + 红色圆形 ✕ 徽章。"""
    c = Canvas()
    c.drop(120, 84, 350, 412, 20, dy=11, grow=5, alpha=0.24)
    c.vgrad(112, 76, 342, 404, 20, [(0.0, "#F7F7FA"), (1.0, "#EDEDF2")],
            stroke="#D1D1D6", sw=5)
    for y, x1 in ((150, 296), (196, 268), (242, 286), (288, 252)):
        c.rrect(148, y, x1, y + 14, 7, "#C7C7CC")
    c.circle(348, 346, 90, "#0A1B33", opacity=0.30)
    c.circle(342, 340, 86, "#C4271D")
    c.vgrad(256, 254, 428, 426, 86, [(0.0, "#FF7A70"), (1.0, "#C4271D")],
            stroke="#8E1B12", sw=6)
    c.gloss(264, 260, 420, 344, 68, alpha=0.45)
    c.stroke([(312, 310), (372, 370)], WHITE, 22)
    c.stroke([(372, 310), (312, 370)], WHITE, 22)
    return c


def _curved_arrow(c: Canvas, *, mirrored: bool = False) -> None:
    """撤销/重做：一段开口朝上的环 + 一枚**从弧端长出来**的箭头。

    做法：箭头是以环心为圆心的**扇段**（与环同心，所以永远接得上），
    再在扇段外缘补一个小三角形成尖。前几版失败的原因都是"箭头靠手摆坐标"，
    一旦和弧的端点对不上，就变成帽子 / 刺 / 墨点。

    缺口半角 40°（右端 -50°、左端 230°），弧覆盖 280°。
    """
    import math

    cx, cy = 250.5, 262.0
    r_out, r_in = 178.0, 100.0
    band = r_out - r_in
    a_start, a_end = -50.0, 230.0     # 顺时针：右侧 → 上方缺口 → 左侧

    def pol(r, deg):
        return (cx + r * math.cos(math.radians(deg)),
                cy + r * math.sin(math.radians(deg)))

    c.sector(cx, cy + 14, r_out, a_start, a_end, "#0A1B33", r_in=r_in, opacity=0.18)
    c.sector(cx, cy, r_out, a_start, a_end, BLUE, r_in=r_in)
    c.sector(cx, cy, r_out, a_start, a_end, BLUE_D, r_in=r_out - 10, opacity=0.35)
    c.sector(cx, cy, r_out, a_start + 8, a_start + 120, BLUE_L, r_in=r_in + 30, opacity=0.42)

    # 箭头：与环同心的扇段，**径向比环带更高**，且越靠自由端越宽 —— 扇段本身就是箭头。
    # 不再额外拼"尖"（那一步只能靠猜坐标，会冒出孤立的小三角）。
    h_out, h_in = r_out + band * 0.34, r_in - band * 0.34
    if not mirrored:
        a0, a1 = a_end - 52.0, a_end + 2.0     # 长在左端，向上张开
    else:
        a0, a1 = a_start - 2.0, a_start + 52.0  # 长在右端
    c.sector(cx, cy, h_out, a0, a1, BLUE_D, r_in=h_in)
    # 扇段顶端削成斜面：靠近自由端的部分用亮色，做出"箭头面"的受光
    if not mirrored:
        c.sector(cx, cy, h_out, a1 - 16, a1, BLUE_L, r_in=h_in + band * 0.18,
                 opacity=0.30)
    else:
        c.sector(cx, cy, h_out, a0, a0 + 16, BLUE_L, r_in=h_in + band * 0.18,
                 opacity=0.30)
    return c


def undo() -> Canvas:
    """撤销：回卷的弧 + 落在缺口处的左向箭头。"""
    c = Canvas()
    _curved_arrow(c, mirrored=False)
    return c


def redo() -> Canvas:
    """重做：撤销的镜像。"""
    c = Canvas()
    _curved_arrow(c, mirrored=True)
    return c


def cut() -> Canvas:
    """剪切：钢质剪刀 —— 两片**粗壮**的刀身交叉，橙色轴钉在交点。

    首版刀身只有 30 单位宽、且两根"把手"是分开的两段线，100 px 下看着像枯枝。
    现在：刀身 46 单位宽、带高光条；把手是完整的两个环。
    """
    import math

    c = Canvas()
    # 两个把手环（钢）：先统一画投影，再画环，避免两环互相压暗
    for sign in (-1, 1):
        c.circle(250.5 + sign * 96, 386, 66, "#0A1B33", opacity=0.22)
    for sign in (-1, 1):
        hx = 250.5 + sign * 96
        c.ring(hx, 380, 62, 30, STEEL_D)
        c.sector(hx, 380, 62, 180, 360, STEEL_L, r_in=44, opacity=0.5)
    # 刀身：两条交叉的粗线（带一条亮面高光 = 金属刃口）
    for sign in (-1, 1):
        tip_x = 250.5 + sign * 104
        c.stroke([(250.5, 250), (tip_x, 96)], "#0A1B33", 50, opacity=0.18)
        c.stroke([(250.5, 250), (tip_x, 96)], "#E5E5EA", 44)
        c.stroke([(250.5, 250), (tip_x, 96)], "#C7C7CC", 16, opacity=0.9)
    # 把手到轴心的连杆
    for sign in (-1, 1):
        c.stroke([(250.5, 250), (250.5 + sign * 96, 330)], STEEL_D, 34)
    # 轴钉
    c.circle(250.5, 250.5, 36, "#0A1B33", opacity=0.35)
    c.circle(250.5, 244, 32, ORANGE_D)
    c.circle(250.5, 239, 22, ORANGE)
    c.circle(243, 231, 8, "#FFE3C2", opacity=0.95)
    return c


def copy() -> Canvas:
    """复制：两张叠纸（前白后蓝），一看就是"同一份文件的第二张"。"""
    c = Canvas()
    c.rrect(190, 74, 400, 320, 20, "#0A1B33", opacity=0.20)
    c.vgrad(182, 66, 392, 312, 20, [(0.0, BLUE_L), (1.0, BLUE)], stroke=BLUE_D, sw=5)
    c.drop(100, 176, 322, 424, 20, dy=12, alpha=0.28)
    c.vgrad(92, 168, 314, 416, 20, [(0.0, WHITE), (1.0, PAPER)], stroke="#D1D1D6", sw=5)
    for y, x1 in ((214, 276), (258, 248), (302, 268), (346, 226)):
        c.rrect(122, y, x1, y + 14, 7, "#D1D1D6")
    return c


def paste() -> Canvas:
    """粘贴：一块木质写字板（夹住一张纸），蓝纸从上方落下。"""
    c = Canvas()
    # 板
    c.drop(92, 150, 410, 424, 28, dy=12, alpha=0.3)
    c.vgrad(84, 142, 402, 416, 28, [(0.0, "#D9A97C"), (1.0, "#8F5F33")],
            stroke="#7A4E22", sw=6)
    c.gloss(92, 150, 394, 250, 22, alpha=0.4)
    # 纸
    c.rrect(134, 178, 352, 402, 12, PAPER)
    for y, x1 in ((216, 320), (258, 292), (300, 312)):
        c.rrect(160, y, x1, y + 12, 6, "#D1D1D6")
    # 夹子（钢质）
    c.vgrad(206, 112, 290, 190, 16, [(0.0, "#F2F2F7"), (1.0, "#AEAEB2")],
            stroke="#48484A", sw=4)
    c.rrect(206, 112, 290, 140, 12, "#FFFFFF", opacity=0.35)
    # 落下的蓝纸（上方，带向下箭头感）
    c.rrect(150, 236, 336, 300, 12, BLUE, opacity=0.18)
    c.stroke([(250.5, 214), (250.5, 268)], BLUE_D, 20)
    return c


def find() -> Canvas:
    """查找：钢圈放大镜 + 蓝玻璃镜片 + 木/钢柄。"""
    c = Canvas()
    # 柄
    c.stroke([(322, 322), (410, 410)], "#0A1B33", 46)
    c.stroke([(322, 322), (410, 410)], "#9A5E2A", 36)
    c.stroke([(330, 330), (404, 404)], "#F0B57E", 12, opacity=0.8)
    # 镜圈
    c.circle(218, 218, 150, "#0A1B33", opacity=0.28)
    c.circle(212, 210, 144, "#C7C7CC")
    c.circle(212, 210, 128, "#F2F2F7")
    # 镜片（蓝玻璃）
    c.circle(212, 210, 118, "#5AC8FA")
    c.vgrad(100, 98, 330, 328, 118, [(0.0, ("#E8F6FF", 1.0)), (1.0, ("#5AC8FA", 1.0))])
    # 玻璃斜反光
    c.poly([(140, 210), (212 - 20, 210), (212 + 40, 108), (212 - 6, 100)], "#FFFFFF",
           opacity=0.45)
    return c


def replace() -> Canvas:
    """替换：两条**反向平行**的黄色箭头（上：旧的换出去；下：新的换进来）。

    首版是两个互相咬合的弧，缺箭头尖，读起来像"循环/刷新"。平行双箭头是
    "替换"的通行画法，且与 undo/redo 的"单弧"在形状上不冲突。
    """
    c = Canvas()
    for dy, col, dark in ((-52, YELLOW, YELLOW_D), (52, "#5AC8FA", "#0055CC")):
        y = 250 + dy
        c.rrect(118, y - 26, 352, y + 26, 26, dark, opacity=0.35)
        c.rrect(118, y - 26, 352, y + 26, 26, col)
        c.rrect(118, y - 20, 352, y - 2, 9, "#FFFFFF", opacity=0.45)
    # 上箭头：指右；下箭头：指左（形成"交换"）
    c.poly([(352, 250 - 52 - 56), (352, 250 - 52 + 56), (444, 250 - 52)], YELLOW_D)
    c.poly([(118, 250 + 52 + 56), (118, 250 + 52 - 56), (26, 250 + 52)], "#0055CC")
    return c


def goto_line() -> Canvas:
    """跳转到行：蓝色圆角块上一枚清晰的 "#"，右侧是一列行号刻度。

    首版 "#" 的横线伸得太长（变成了斜线堆），刻度也太细。
    现在 "#" 用标准两竖两横的比例、笔画 30 单位；右侧刻度是**行号槽**的样子：
    一列短横 + 一条当前行高亮。
    """
    c = Canvas()
    c.solid(68, 68, 433, 433, 50, "#5AC8FA", BLUE_D, rim="#BFE1FF", sw=6,
            gloss_alpha=0.40)
    # 行号槽（右侧）
    c.rrect(330, 96, 402, 406, 18, "#0055CC", opacity=0.45)
    ys = [116, 168, 220, 272, 324, 376]
    for i, y in enumerate(ys):
        w = 54 if i != 2 else 62
        col = WHITE if i != 2 else "#FFC53D"
        c.rrect(344, y, 344 + w, y + 16, 8, col, opacity=0.5 if i != 2 else 0.95)
    # "#"
    for x in (166, 244):
        c.stroke([(x + 30, 132), (x - 26, 372)], WHITE, 30)
    for y in (196, 296):
        c.stroke([(108, y), (302, y)], WHITE, 30)
    return c


def bold() -> Canvas:
    """粗体：一个立体"D"形的 B 字块（描边加粗的具象表达）。"""
    c = Canvas()
    c.solid(120, 92, 396, 410, 44, "#98989D", STEEL_D, rim="#C7C7CC", sw=6)
    # "B" 用两条竖 + 三个横向笔画，笔画很粗（就是"粗体"的意思）
    c.rrect(168, 148, 214, 356, 14, WHITE)
    c.rrect(168, 148, 322, 190, 12, WHITE)
    c.rrect(168, 232, 318, 272, 12, WHITE)
    c.rrect(168, 314, 336, 356, 12, WHITE)
    c.rrect(288, 148, 330, 248, 12, WHITE)
    c.rrect(300, 256, 342, 356, 12, WHITE)
    return c


def italic() -> Canvas:
    """斜体：紫色斜滑面 + 一条倾斜笔画。"""
    c = Canvas()
    c.solid(120, 92, 396, 410, 44, "#C98BEF", PURPLE_D, rim="#E5CFF8", sw=6)
    c.stroke([(300, 150), (196, 352)], WHITE, 34)
    c.rrect(178, 136, 322, 168, 14, WHITE)
    c.rrect(162, 336, 306, 368, 14, WHITE)
    return c


def word_wrap() -> Canvas:
    """自动换行：前两行顶满，第三行在右端折回下一行（绿色折返箭头 = "换行生效"）。

    首版把折返箭头压在一条灰条上，还留了一条透明占位条，读起来像"杂乱的线"。
    现在只保留三行文字 + 一个明确的 180° 折返箭头。
    """
    c = Canvas()
    c.rrect(78, 108, 422, 144, 18, "#8E8E93")
    c.rrect(78, 186, 422, 222, 18, "#8E8E93")
    c.rrect(78, 264, 268, 300, 18, "#8E8E93")
    # 折返：右端的半圆弧把光标带回下一行起点
    c.sector(268, 342, 78, 270, 90, GREEN_D, r_in=34)
    c.rrect(190, 376, 268, 402, 13, GREEN_D)
    c.poly([(190, 348), (190, 430), (108, 389)], GREEN_D)
    # 折返后的下一行（短一些）
    c.rrect(78, 372, 160, 402, 15, "#8E8E93")
    return c


# ════════════════════════════════════════════════════════════════════════════
# 视图与导航
# ════════════════════════════════════════════════════════════════════════════


def sidebar() -> Canvas:
    """侧栏：一个窗口，左格被蓝色高亮（"侧栏已展开"）。"""
    c = Canvas()
    c.drop(78, 104, 424, 398, 30, dy=12, alpha=0.28)
    c.vgrad(70, 96, 416, 390, 30, [(0.0, "#FFFFFF"), (1.0, "#F2F2F7")],
            stroke="#C7C7CC", sw=6)
    # 标题栏
    c.rrect(70, 96, 416, 172, 30, "#E5E5EA")
    c.rrect(70, 146, 416, 172, 0, "#E5E5EA")
    for i, col in enumerate(("#FF5F55", "#FF9500", "#34C759")):
        c.circle(112 + i * 44, 134, 13, col)
    # 侧栏高亮块
    c.vgrad(92, 194, 214, 368, 16, [(0.0, BLUE_L), (1.0, BLUE)])
    for y, x1 in ((214, 194), (252, 176), (290, 188), (328, 164)):
        c.rrect(112, y, x1, y + 12, 6, WHITE, opacity=0.75)
    # 主内容区的格子暗示
    for y in (200, 250, 300):
        c.rrect(240, y, 390, y + 12, 6, "#D1D1D6")
    return c


def split_view() -> Canvas:
    """分屏：两块并排面板，中间一道分隔缝，右侧面板偏蓝。"""
    c = Canvas()
    c.drop(70, 104, 240, 398, 22, dy=11, alpha=0.26)
    c.drop(262, 104, 432, 398, 22, dy=11, alpha=0.26)
    c.vgrad(70, 96, 238, 390, 22, [(0.0, "#FFFFFF"), (1.0, "#F2F2F7")],
            stroke="#C7C7CC", sw=6)
    c.vgrad(264, 96, 432, 390, 22, [(0.0, "#D6EFFF"), (1.0, "#5AC8FA")],
            stroke="#0055CC", sw=6)
    for y in (150, 200, 250, 300, 342):
        c.rrect(96, y, 208, y + 12, 6, "#D1D1D6")
    for y in (150, 200, 250, 300, 342):
        c.rrect(290, y, 404, y + 12, 6, WHITE, opacity=0.7)
    return c


def zoom_in() -> Canvas:
    """放大：紫色放大镜 + 白色 +。"""
    c = Canvas()
    c.stroke([(330, 330), (416, 416)], "#0A1B33", 46)
    c.stroke([(330, 330), (416, 416)], PURPLE_D, 36)
    c.circle(216, 216, 150, "#0A1B33", opacity=0.28)
    c.circle(210, 210, 144, "#C98BEF")
    c.circle(210, 210, 126, "#F7F0FF")
    c.gloss(88, 88, 336, 210, 110, alpha=0.7)
    c.rrect(196, 142, 224, 278, 14, PURPLE_D)
    c.rrect(140, 198, 280, 226, 14, PURPLE_D)
    return c


def zoom_out() -> Canvas:
    """缩小：同一把放大镜，只有一条 -。"""
    c = Canvas()
    c.stroke([(330, 330), (416, 416)], "#0A1B33", 46)
    c.stroke([(330, 330), (416, 416)], PURPLE_D, 36)
    c.circle(216, 216, 150, "#0A1B33", opacity=0.28)
    c.circle(210, 210, 144, "#C98BEF")
    c.circle(210, 210, 126, "#F7F0FF")
    c.gloss(88, 88, 336, 210, 110, alpha=0.7)
    c.rrect(140, 198, 280, 226, 14, PURPLE_D)
    return c


def preview() -> Canvas:
    """预览：一只"眼睛"，虹膜是品牌蓝的圆环 + 白色高光点。

    首版用两个三角拼眼白，边缘是硬直线，看起来像"盾牌"。
    现在眼白是**上下两条二次贝塞尔弧**围成的水滴/杏仁形，边缘连续。
    """
    import math

    c = Canvas()
    # 眼白：两条弧（上弧和下弧镜像）
    top, bot, left, right = 128.0, 392.0, 52.0, 449.0
    # 用一系列扇形拼不出杏仁形，这里改用逐行插值出的多边形（弧线足够密）
    upper, lower = [], []
    n = 96
    for i in range(n + 1):
        t = i / n
        x = left + (right - left) * t
        # 抛物线的半高：两端为 0，中间最大
        k = 1.0 - (2 * t - 1) ** 2
        upper.append((x, 250.5 - k * (250.5 - top)))
        lower.append((x, 250.5 + k * (bot - 250.5)))
    c.poly(upper + list(reversed(lower)), "#F2F8FF")
    # 虹膜
    c.circle(250.5, 250.5, 104, "#0B2E52")
    c.sector(250.5, 250.5, 104, 200, 340, "#12507F", r_in=0)
    c.circle(250.5, 250.5, 84, BLUE)
    c.circle(250.5, 250.5, 52, "#08203A")
    for a in range(0, 360, 30):
        x = 250.5 + 66 * math.cos(math.radians(a))
        y = 250.5 + 66 * math.sin(math.radians(a))
        c.circle(x, y, 10, "#5AC8FA", opacity=0.55)
    c.circle(218, 214, 28, WHITE, opacity=0.92)
    c.circle(284, 288, 12, WHITE, opacity=0.5)
    return c


def outline() -> Canvas:
    """大纲：一列按层级缩进的条目，蓝色表示当前章节（书签式的大纲）。"""
    c = Canvas()
    c.drop(74, 104, 428, 398, 28, dy=12, alpha=0.26)
    c.vgrad(66, 96, 420, 390, 28, [(0.0, "#FFFFFF"), (1.0, "#F2F2F7")],
            stroke="#C7C7CC", sw=6)
    levels = [(0, BLUE, 168), (1, "#C7C7CC", 132), (1, "#C7C7CC", 148),
              (2, PURPLE, 108), (1, "#C7C7CC", 140), (0, BLUE, 176)]
    y = 132
    for ind, col, w in levels:
        c.rrect(102 + ind * 40, y, 102 + ind * 40 + w, y + 26, 12, col)
        y += 46
    return c


def theme() -> Canvas:
    """主题：同一块圆盘，左半"白天"（金阳 + 光晕）、右半"夜晚"（深蓝 + 星点）。

    首版用了一个"减法圆"去挖月亮缺口，结果右半看起来像被咬了一口。
    现在明确是**左亮右暗的同一物件** —— 读作"切换"，而不是"某个月亮"。
    """
    import math

    c = Canvas()
    cx, cy, R = 250.5, 252.0, 176.0
    c.circle(cx, cy + 14, R, "#0A1B33", opacity=0.26)
    c.circle(cx, cy, R, "#FFD60A")
    # 右半：夜空
    c.sector(cx, cy, R, 270, 90, "#1C1C1E")
    c.sector(cx, cy, R, 270, 90, "#3A3A3C", r_in=R - 34, opacity=0.5)
    # 左半：太阳 + 光晕
    c.circle(cx - 88, cy - 6, 62, "#FFF5C9")
    c.circle(cx - 88, cy - 6, 40, "#FFFFFF", opacity=0.9)
    for a in range(0, 360, 45):
        x0 = cx - 88 + 70 * math.cos(math.radians(a))
        y0 = cy - 6 + 70 * math.sin(math.radians(a))
        x1 = cx - 88 + 96 * math.cos(math.radians(a))
        y1 = cy - 6 + 96 * math.sin(math.radians(a))
        if x1 < cx - 6:  # 只画在左半
            c.stroke([(x0, y0), (x1, y1)], "#FFECAD", 12)
    # 右半：星点
    for x, y, r in ((330, 170, 13), (372, 262, 10), (312, 330, 11)):
        c.circle(x, y, r, "#FFD60A")
    # 分界：一条亮线 + 圆环
    c.rrect(cx - 6, cy - R + 6, cx + 6, cy + R - 6, 6, "#FFFFFF", opacity=0.9)
    c.ring(cx, cy, R, R - 12, "#FFFFFF", opacity=0.55)
    return c


def collapse() -> Canvas:
    """折叠：向内收拢的双箭头（上下两条向中线收的折线）+ 中间粗折痕。"""
    c = Canvas()
    c.solid(92, 92, 408, 408, 40, "#98989D", STEEL_D, rim="#C7C7CC", sw=6,
            gloss_alpha=0.38)
    c.stroke([(150, 150), (250, 250), (350, 150)], WHITE, 30)
    c.stroke([(150, 350), (250, 250), (350, 350)], WHITE, 30)
    return c


def outline_expand() -> Canvas:
    """展开：向外张开的双箭头（折叠的镜像）。"""
    c = Canvas()
    c.solid(92, 92, 408, 408, 40, "#98989D", STEEL_D, rim="#C7C7CC", sw=6,
            gloss_alpha=0.38)
    c.stroke([(150, 250), (250, 150), (350, 250)], WHITE, 30)
    c.stroke([(150, 250), (250, 350), (350, 250)], WHITE, 30)
    return c


# ════════════════════════════════════════════════════════════════════════════
# 索引 / 后台任务（产品主张的可视化）
# ════════════════════════════════════════════════════════════════════════════


def index_scan() -> Canvas:
    """建索引：一只**表盘**，蓝色进度扇已扫过 60°–230°，橙色指针停在缺口处。

    对应产品主张「索引在后台建、可随时打断」—— 所以画的是"正在转动的表盘"，
    不是"已完成的对勾"。首版表盘的内外圈半径没对齐（内圆 54 却配了 40 的心），
    而且刻度压在进度弧上，看起来很脏。现在：外环带 = 进度、内盘 = 干净的表芯。
    """
    import math

    c = Canvas()
    cx, cy = 250.5, 256.0
    R_OUT, R_IN = 196.0, 126.0

    c.circle(cx, cy + 14, R_OUT, "#0A1B33", opacity=0.24)
    # 刻度环（底）
    c.circle(cx, cy, R_OUT, "#D1D1D6")
    c.circle(cx, cy, R_OUT - 8, "#E7EEF8")
    # 进度弧（蓝，从 -90° 顺时针扫 150°）
    c.sector(cx, cy, R_OUT - 10, -90, 60, BLUE, r_in=R_IN + 6)
    c.sector(cx, cy, R_OUT - 10, -90, 60, BLUE_L, r_in=R_OUT - 26, opacity=0.45)
    # 刻度：只画在未完成的一侧（避免压在进度弧上）
    for a in range(0, 360, 30):
        x0 = cx + (R_OUT - 4) * math.cos(math.radians(a))
        y0 = cy + (R_OUT - 4) * math.sin(math.radians(a))
        x1 = cx + (R_OUT - 18) * math.cos(math.radians(a))
        y1 = cy + (R_OUT - 18) * math.sin(math.radians(a))
        in_progress = (-90 <= a - 360 or a <= 60)
        c.stroke([(x0, y0), (x1, y1)], "#98989D" if not in_progress else "#FFFFFF",
                 9, opacity=0.8)
    # 表芯
    c.circle(cx, cy, R_IN, "#FFFFFF")
    c.circle(cx, cy, R_IN, "#D1D1D6", opacity=0.5)
    c.circle(cx, cy, 30, ORANGE_D)
    c.circle(cx, cy, 20, ORANGE)
    # 指针（指向已扫过的末端）
    ang = math.radians(60)
    tip = (cx + (R_IN - 16) * math.cos(ang), cy + (R_IN - 16) * math.sin(ang))
    c.stroke([(cx, cy), tip], "#C26A00", 26)
    c.stroke([(cx, cy), tip], ORANGE, 16)
    return c


def cancel() -> Canvas:
    """取消：红色八角"停止"键（可取消是产品的一条硬纪律）。"""
    c = Canvas()
    c.circle(250.5, 266, 186, "#0A1B33", opacity=0.28)
    c.circle(250.5, 254, 178, "#C4271D")
    c.circle(250.5, 254, 158, "#FDF2F1")
    c.circle(250.5, 254, 132, "#FF3B30")
    c.gloss(128, 120, 374, 240, 120, alpha=0.4)
    c.rrect(206, 210, 296, 298, 18, WHITE)
    return c


def progress() -> Canvas:
    """进度：**带边框的进度槽** + 已完成的绿色段 + 一个橙色游标（正在推进）。

    首版是"整根圆角条 + 一个圆头"，读作胶囊药丸。
    现在加了一圈明确的凹槽边框、绿色只填到 60%、游标是菱形指针 —— 一眼是"进度"。
    """
    c = Canvas()
    x0, y0, x1, y1 = 62, 204, 440, 300
    c.drop(x0, y0, x1, y1, 48, dy=12, alpha=0.26)
    # 凹槽：外框 + 内底（内底比外框暗 = 凹进去）
    c.vgrad(x0, y0, x1, y1, 48, [(0.0, "#AEAEB2"), (1.0, "#8E8E93")],
            stroke="#48484A", sw=6)
    c.rrect(x0 + 14, y0 + 14, x1 - 14, y1 - 14, 34, "#E5E5EA")
    c.rrect(x0 + 14, y0 + 14, x1 - 14, y1 - 14, 34, "#48484A", opacity=0.35)
    # 已完成段（绿）
    fill_x1 = x0 + 14 + (x1 - x0 - 28) * 0.62
    c.vgrad(x0 + 14, y0 + 14, fill_x1, y1 - 14, 34, [(0.0, "#5CE39A"), (1.0, "#1E9E45")])
    c.gloss(x0 + 20, y0 + 18, fill_x1 - 6, y0 + 46, 20, alpha=0.45)
    # 游标（橙色菱形）
    c.poly([(fill_x1, y0 - 8), (fill_x1 + 34, (y0 + y1) / 2), (fill_x1, y1 + 8),
            (fill_x1 - 34, (y0 + y1) / 2)], ORANGE_D)
    c.poly([(fill_x1, y0 - 2), (fill_x1 + 26, (y0 + y1) / 2), (fill_x1, y1 + 2),
            (fill_x1 - 26, (y0 + y1) / 2)], ORANGE)
    return c


# ════════════════════════════════════════════════════════════════════════════
# 外部工具 / 管道 / 编码
# ════════════════════════════════════════════════════════════════════════════


def terminal() -> Canvas:
    """终端/管道：深色玻璃屏 + 绿字提示符 + 光标（"选区管道给任意命令"）。"""
    c = Canvas()
    c.drop(66, 110, 434, 392, 28, dy=12, alpha=0.3)
    c.vgrad(58, 100, 426, 384, 28, [(0.0, "#1C1C1E"), (1.0, "#0F0F10")],
            stroke="#48484A", sw=6)
    for i, col in enumerate(("#FF5F55", "#FF9500", "#34C759")):
        c.circle(104 + i * 42, 140, 12, col)
    c.stroke([(112, 234), (168, 278), (112, 322)], "#3CE07F", 26)
    c.rrect(196, 300, 340, 328, 14, "#3CE07F")
    c.rrect(196, 300, 240, 328, 14, "#A8F5C8", opacity=0.6)
    return c


def line_ending() -> Canvas:
    """换行符：一段被 CRLF 箭头折叠起来的纸带（LF 与 CRLF 的转换）。"""
    c = Canvas()
    c.drop(70, 196, 300, 330, 22, dy=11, alpha=0.24)
    c.vgrad(62, 188, 292, 322, 22, [(0.0, WHITE), (1.0, "#F2F2F7")],
            stroke="#C7C7CC", sw=5)
    for y, x1 in ((218, 262), (266, 238)):
        c.rrect(90, y, x1, y + 14, 7, "#D1D1D6")
    # 折返箭头（回车符号）
    c.stroke([(292, 254), (392, 254), (392, 340)], ORANGE, 26)
    c.poly([(348, 340), (392, 404), (436, 340)], ORANGE)
    c.circle(250, 262, 0, ORANGE)
    return c


def encoding() -> Canvas:
    """编码：一块芯片（金色引脚 + 深蓝核心，核心上是白色的 "A" 与它的字节值）。

    首版引脚在竖直方向错位（芯片 132–394、引脚却从 168 起每 62 一步），
    看起来很随意。现在严格对称：4 根引脚按芯片高度等分，左右镜像。
    """
    c = Canvas()
    top, bot = 136, 388
    c.drop(122, top, 380, bot, 26, dy=12, alpha=0.28)
    # 引脚：4 对，按芯片高度等分
    span = bot - top
    for i in range(4):
        y = top + span * (i + 0.5) / 4 - 17
        c.rrect(70, y, 128, y + 34, 13, "#C99A12")
        c.rrect(374, y, 432, y + 34, 13, "#C99A12")
        c.rrect(74, y + 4, 124, y + 14, 6, "#FFE070", opacity=0.8)
        c.rrect(378, y + 4, 428, y + 14, 6, "#FFE070", opacity=0.8)
    c.vgrad(122, top, 380, bot, 28, [(0.0, "#AEAEB2"), (1.0, "#48484A")],
            stroke="#1C1C1E", sw=6)
    c.rrect(166, top + 34, 336, bot - 34, 18, "#0F1320")
    # A 字（字符）
    c.stroke([(206, bot - 76), (251, top + 78), (296, bot - 76)], "#5AC8FA", 26)
    c.rrect(224, 258, 278, 284, 12, "#5AC8FA")
    return c


def readonly() -> Canvas:
    """只读：金色挂锁**扣在纸页右下角**（骑在边缘上，不把纸劈成两半）。

    首版锁体压在纸中间，把纸切成"上半页 + 一条缝"，还留了半截锁梁在纸外。
    现在锁是"挂在纸角上"的独立物件：锁梁在纸上，锁体探出纸外 —— 这是档案/封条的做法。
    """
    import math

    c = Canvas()
    c.drop(112, 66, 336, 386, 20, dy=11, grow=5, alpha=0.24)
    c.vgrad(104, 58, 328, 378, 20, [(0.0, WHITE), (1.0, "#F2F2F7")],
            stroke="#C7C7CC", sw=5)
    for y, x1 in ((130, 288), (174, 258), (218, 278)):
        c.rrect(136, y, x1, y + 14, 7, "#D1D1D6")
    # 锁梁：半圆环，开口朝下，两腿插进锁体
    lx, ly = 320, 316
    c.sector(lx, ly, 92, 180, 360, "#6E4A00", r_in=62, opacity=0.35)
    c.sector(lx, ly - 4, 92, 180, 360, "#E8A317", r_in=62)
    c.rrect(lx - 92, ly - 4, lx - 62, ly + 40, 8, "#E8A317")
    c.rrect(lx + 62, ly - 4, lx + 92, ly + 40, 8, "#E8A317")
    c.sector(lx, ly - 4, 88, 196, 344, "#FFD60A", r_in=66, opacity=0.7)
    # 锁体：金色立方块（探出纸外）
    c.circle(lx, ly + 60, 104, "#0A1B33", opacity=0.26)
    c.vgrad(lx - 88, ly + 30, lx + 88, ly + 176, 30, [(0.0, "#FFD60A"), (1.0, "#C98A00")],
            stroke="#8F6000", sw=5)
    c.gloss(lx - 80, ly + 36, lx + 80, ly + 96, 24, alpha=0.5)
    c.circle(lx, ly + 86, 22, "#3A2C00")
    c.rrect(lx - 11, ly + 86, lx + 11, ly + 130, 10, "#3A2C00")
    return c


def wrap_arrow() -> Canvas:
    """折行/重排：一条蓝色纸带在中线折返（几何上最干净的"换行"表达）。"""
    c = Canvas()
    c.stroke([(96, 132), (356, 132), (356, 300), (160, 300)], BLUE, 34)
    c.poly([(196, 250), (196, 350), (96, 300)], BLUE)
    c.stroke([(96, 132), (356, 132)], BLUE_L, 12, opacity=0.7)
    c.rrect(96, 366, 340, 400, 16, "#D1D1D6")
    return c


def search_scopes() -> Canvas:
    """范围搜索：放大镜里框住一段选区（"只在这个函数里找"）。"""
    c = Canvas()
    c.stroke([(330, 330), (416, 416)], "#0A1B33", 46)
    c.stroke([(330, 330), (416, 416)], "#9A5E2A", 36)
    c.circle(216, 216, 150, "#0A1B33", opacity=0.28)
    c.circle(210, 210, 144, "#C7C7CC")
    c.circle(210, 210, 126, "#F2F2F7")
    c.gloss(88, 88, 336, 210, 110, alpha=0.5)
    # 镜片里的选区：蓝底 + 左右两条括号
    c.vgrad(122, 158, 300, 266, 14, [(0.0, ("#007AFF", 0.85)), (1.0, ("#0055CC", 0.85))])
    for y in (178, 212, 246):
        c.rrect(146, y, 276, y + 12, 6, WHITE, opacity=0.85)
    c.stroke([(118, 146), (100, 146), (100, 278), (118, 278)], PURPLE, 18)
    c.stroke([(302, 146), (320, 146), (320, 278), (302, 278)], PURPLE, 18)
    return c


def regex() -> Canvas:
    """正则：紫色底上的 `.*` 星号 —— 但星号画成**六角星**（不是三叉的"Y"）。

    首版三条笔画交于中心、夹角 120°，在 16 px 下就是一个"Y"。
    现在用 6 根短辐条 + 中心圆，像真正的"星号键"，并且右下角补一个点（`.` 的通配语义）。
    """
    import math

    c = Canvas()
    c.solid(84, 84, 408, 408, 44, "#C98BEF", PURPLE_D, rim="#E5CFF8", sw=6,
            gloss_alpha=0.4)
    cx, cy = 232, 228
    for a in (60, 120, 180, 240, 300, 0):
        x = cx + 84 * math.cos(math.radians(a))
        y = cy + 84 * math.sin(math.radians(a))
        c.stroke([(cx, cy), (x, y)], WHITE, 26)
    c.circle(cx, cy, 30, WHITE)
    c.circle(cx, cy, 14, PURPLE_D)
    # 通配点
    c.circle(340, 340, 30, "#FFC53D")
    return c


def word_case() -> Canvas:
    """大小写：一枚 "Aa" 拨动开关 —— 左端蓝 A、右端黄 a，中间滑块在右（当前=小写）。

    首版是两个错位叠放的色块，"A" 和 "a" 互相遮挡、还读成 "A@"。
    现在明确是**同一个开关的两个档位**，比"两个字母并排"更直接地表达"切换"。
    """
    c = Canvas()
    # 开关槽
    c.drop(48, 168, 452, 336, 84, dy=12, alpha=0.26)
    c.vgrad(40, 160, 444, 328, 84, [(0.0, "#48484A"), (1.0, "#3A3A3C")],
            stroke="#1C1C1E", sw=6)
    c.rrect(52, 172, 432, 316, 74, "#1C1C1E", opacity=0.55)
    # 左档：A（蓝，未选中 → 暗）
    c.stroke([(106, 286), (150, 200), (194, 286)], "#5AC8FA", 22, opacity=0.85)
    c.rrect(122, 250, 178, 272, 10, "#5AC8FA", opacity=0.85)
    # 右档：a（黄，选中 → 亮）
    c.circle(322, 246, 52, "#FFD60A")
    c.circle(322, 262, 30, "#D99A0B")
    c.rrect(322, 196, 348, 300, 12, "#FFD60A")
    # 滑块（在右）
    c.vgrad(240, 168, 424, 320, 72, [(0.0, "#FFF8DC"), (1.0, "#E8A317")],
            stroke="#9C6B00", sw=5)
    c.gloss(250, 176, 414, 252, 60, alpha=0.55)
    c.circle(332, 244, 44, "#D99A0B", opacity=0.0)
    return c


def match_case() -> Canvas:
    """全词匹配：**两条绿色边界墙**夹住一个完整的词，墙外是被排除的残段。

    首版墙是细线、词是灰条，读起来像字距调整。现在：
    墙足够粗（26 单位）且带亮面，墙内是一个醒目的蓝色词块，墙外残段压得很淡。
    """
    c = Canvas()
    # 墙外的残段（淡 = 被排除）
    c.rrect(44, 232, 116, 262, 14, "#AEAEB2", opacity=0.45)
    c.rrect(384, 232, 456, 262, 14, "#AEAEB2", opacity=0.45)
    # 边界墙（带高光条，读作"墙"而不是"线"）
    for x in (134, 340):
        c.rrect(x + 4, 112, x + 30, 396, 13, "#0A1B33", opacity=0.16)
        c.rrect(x, 108, x + 26, 392, 13, GREEN_D)
        c.rrect(x, 108, x + 9, 392, 5, "#A8F5C8", opacity=0.75)
    # 墙内的词
    c.rrect(186, 210, 318, 278, 34, "#0055CC")
    c.rrect(186, 210, 318, 236, 24, BLUE_L, opacity=0.55)
    c.rrect(186, 210, 318, 278, 34, BLUE, opacity=0.0)
    # 上下两条其它行的暗示
    c.rrect(186, 124, 290, 152, 14, "#C7C7CC")
    c.rrect(186, 356, 306, 384, 14, "#C7C7CC")
    return c


def find_next() -> Canvas:
    """查找下一个：放大镜 + 向右的蓝色箭头（"继续往后找"）。"""
    c = Canvas()
    c.stroke([(300, 300), (386, 386)], "#0A1B33", 42)
    c.stroke([(300, 300), (386, 386)], "#9A5E2A", 32)
    c.circle(200, 200, 132, "#0A1B33", opacity=0.26)
    c.circle(194, 194, 126, "#C7C7CC")
    c.circle(194, 194, 110, "#F2F2F7")
    c.circle(194, 194, 102, "#5AC8FA")
    c.gloss(104, 100, 288, 210, 90, alpha=0.55)
    # 下箭头
    c.poly([(316, 264), (420, 264), (368, 342)], BLUE)
    return c


# ── 注册表 ─────────────────────────────────────────────────────────────────

# (文件名, 中文名, 分组, 构建函数)
ICONS = [
    ("new",        "新建",       "file",   new_file),
    ("open",       "打开",       "file",   open_file),
    ("save",       "保存",       "file",   save_file),
    ("close",      "关闭",       "file",   close_file),
    ("undo",       "撤销",       "edit",   undo),
    ("redo",       "重做",       "edit",   redo),
    ("cut",        "剪切",       "edit",   cut),
    ("copy",       "复制",       "edit",   copy),
    ("paste",      "粘贴",       "edit",   paste),
    ("find",       "查找",       "search", find),
    ("find-next",  "查找下一个", "search", find_next),
    ("replace",    "替换",       "search", replace),
    ("goto-line",  "跳转到行",   "search", goto_line),
    ("regex",      "正则",       "search", regex),
    ("match-case", "大小写",     "search", match_case),
    ("word-case",  "全词匹配",   "search", word_case),
    ("search-scope", "范围内搜索", "search", search_scopes),
    ("bold",       "粗体",       "format", bold),
    ("italic",     "斜体",       "format", italic),
    ("word-wrap",  "自动换行",   "format", word_wrap),
    ("line-ending", "换行符",    "format", line_ending),
    ("encoding",   "编码",       "format", encoding),
    ("sidebar",    "侧栏",       "view",   sidebar),
    ("split-view", "分屏",       "view",   split_view),
    ("zoom-in",    "放大",       "view",   zoom_in),
    ("zoom-out",   "缩小",       "view",   zoom_out),
    ("preview",    "预览",       "view",   preview),
    ("outline",    "大纲",       "view",   outline),
    ("theme",      "主题",       "view",   theme),
    ("collapse",   "折叠",       "view",   collapse),
    ("expand",     "展开",       "view",   outline_expand),
    ("index-scan", "建索引",     "task",   index_scan),
    ("cancel",     "取消",       "task",   cancel),
    ("progress",   "进度",       "task",   progress),
    ("terminal",   "终端",       "tools",  terminal),
    ("readonly",   "只读",       "tools",  readonly),
    ("wrap-arrow", "重排",       "tools",  wrap_arrow),
]
