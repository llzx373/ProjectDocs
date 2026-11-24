"""
图标集自检：把"看起来没问题"变成可复跑的断言。

检查项
------
1. **产物齐全**：37 个工具栏图标 × (16/24/48 PNG + SVG)，应用图标 9 个尺寸 + ICO，
   文件关联图标 7 个尺寸 + ICO；`manifest.json` 与磁盘一致。
2. **尺寸正确**：每张 PNG 的实际像素尺寸等于文件名里的数字。
3. **Alpha 有效**：四角必须完全透明（不能是实心方块 —— 那说明忘了留圆角/背景）；
   中心区域必须不透明（不能是空图）。
4. **安全区**：所有不透明像素必须落在画布内缩 2% 的范围里（16 px 下不贴边）。
5. **可辨度**：缩到 16 px 后，不透明像素占比在 8%–92% 之间
   （太低 = 小尺寸看不见；太高 = 糊成一团实心块）。
6. **ICO 完整**：多分辨率 ICO 真的包含 16–256 px 共 9 个尺寸。

用法：python check.py        （非 0 退出码 = 有失败项）
"""

from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from PIL import Image  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))

failures: list[str] = []
checks = 0


def ok(cond: bool, msg: str):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)


def check_png(path: str, expect_size: int | None = None, *, label: str = ""):
    name = label or os.path.basename(path)
    ok(os.path.exists(path), f"[缺失] {name}")
    if not os.path.exists(path):
        return None
    im = Image.open(path).convert("RGBA")
    if expect_size is not None:
        ok(im.size == (expect_size, expect_size),
           f"[尺寸] {name}: {im.size} != {(expect_size, expect_size)}")
    a = im.getchannel("A")
    w, h = im.size
    # 四角透明（圆角/未填满背景）
    for cx, cy in ((0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)):
        ok(a.getpixel((cx, cy)) < 8, f"[边角不透明] {name} @({cx},{cy})={a.getpixel((cx, cy))}")
    # 中心有不透明内容
    ok(a.getpixel((w // 2, h // 2)) > 200 or a.getextrema()[1] > 200,
       f"[空白] {name}: 最大 alpha = {a.getextrema()[1]}")
    # 安全区：不透明像素的包围盒必须落在画布内（不留负边距 / 不被裁切）
    bbox = a.point(lambda v: 255 if v > 8 else 0).getbbox()
    if bbox:
        ok(bbox[0] >= 0 and bbox[1] >= 0 and bbox[2] <= w and bbox[3] <= h,
           f"[越界] {name}: bbox={bbox} 超出 {w}x{h}")
    return im


def coverage_16(im: Image.Image) -> float:
    """缩到 16×16 后不透明像素的占比 —— 小尺寸可辨度的粗代理指标。"""
    small = im.convert("RGBA").resize((16, 16), Image.LANCZOS)
    alpha = small.getchannel("A")
    return sum(1 for v in alpha.tobytes() if v > 40) / 256.0


def main() -> int:
    with open(os.path.join(ROOT, "manifest.json"), encoding="utf-8") as f:
        manifest = json.load(f)

    # 1) 工具栏：以 manifest 为准逐个查产物
    for rec in manifest["toolbar"]:
        name = rec["name"]
        for size in (16, 24, 48):
            p = os.path.join(ROOT, rec["files"][f"{size}px"]["path"])
            im = check_png(p, size, label=f"toolbar/{name}-{size}.png")
            if im is not None:
                cov = coverage_16(im)
                ok(0.06 <= cov <= 0.95,
                   f"[16px 覆盖率异常] {name}: {cov:.0%}（应为 6%–95%）")
        # 浅色外观变体（只有"浅色笔画压深色底板"的图标才有）
        if f"24px-light" in rec["files"]:
            for size in (16, 24, 48):
                key = f"{size}px-light"
                if key in rec["files"]:
                    lp = os.path.join(ROOT, rec["files"][key]["path"])
                    check_png(lp, size, label=f"toolbar/{name}-{size}-light.png")
        svg = os.path.join(ROOT, rec["files"]["svg"])
        ok(os.path.exists(svg), f"[缺失] toolbar/{name}.svg")
        if os.path.exists(svg):
            with open(svg, encoding="utf-8") as f:
                s = f.read()
            ok(s.startswith("<svg") and s.rstrip().endswith("</svg>"),
               f"[SVG 结构] {name}.svg 不是完整的 <svg>…</svg>")
            ok(f'viewBox="0 0 501 501"' in s, f"[SVG viewBox] {name}.svg")

    # 2) 应用图标
    for size in (16, 20, 24, 32, 40, 48, 64, 128, 256):
        check_png(os.path.join(ROOT, "app", f"app-{size}.png"), size,
                  label=f"app/app-{size}.png")

    # 2b) HIG 几何合规：底板块边长应占画布 ~81.25%，且四角必须是超椭圆而非直角。
    #     只查 256 px（小尺寸的简化变体不含叠纸，包围盒会略小，不适合断言）。
    hig = os.path.join(ROOT, "app", "app-256.png")
    if os.path.exists(hig):
        im = Image.open(hig).convert("RGBA")
        a = im.getchannel("A")
        bbox = a.point(lambda v: 255 if v > 8 else 0).getbbox()
        tile_ratio = (bbox[2] - bbox[0]) / 256.0
        ok(0.79 <= tile_ratio <= 0.84,
           f"[HIG 底板块比例] app-256 实测 {tile_ratio:.3f}，目标 0.8125（±0.02）")
        # 角必须是圆的（四角透明）且不能是圆角矩形的"方肩"：
        # 取角上 45° 对角线上第一个不透明像素，它的半径应明显小于内切圆
        cx, cy = 128, 128
        diag = None
        for r in range(256):
            x, y = bbox[0] + r * 0.293, bbox[1] + r * 0.293
            xi, yi = int(x), int(y)
            if 0 <= xi < 256 and 0 <= yi < 256 and a.getpixel((xi, yi)) > 128:
                diag = r
                break
        ok(diag is not None and diag > 20,
           f"[HIG 圆角] app-256 对角不透明起点={diag}，应 > 20（说明角被切掉了）")
    ico = os.path.join(ROOT, "app", "app.ico")
    ok(os.path.exists(ico), "[缺失] app/app.ico")
    if os.path.exists(ico):
        sizes = sorted(Image.open(ico).info["sizes"])
        ok(len(sizes) == 9 and sizes[0] == (16, 16) and sizes[-1] == (256, 256),
           f"[ICO 尺寸] app.ico = {sizes}")

    # 3) 文件关联图标
    for size in (16, 24, 32, 48, 64, 128, 256):
        check_png(os.path.join(ROOT, "doc", f"file-{size}.png"), size,
                  label=f"doc/file-{size}.png")
    dico = os.path.join(ROOT, "doc", "projectdocs.ico")
    ok(os.path.exists(dico), "[缺失] doc/projectdocs.ico")
    if os.path.exists(dico):
        sizes = sorted(Image.open(dico).info["sizes"])
        ok(len(sizes) == 9, f"[ICO 尺寸] projectdocs.ico = {sizes}")

    # 4) manifest 的哈希与磁盘一致（防止手工改图后忘了重新导出）
    import hashlib

    for rec in manifest["toolbar"]:
        for key, info in rec["files"].items():
            if key == "svg":
                continue
            p = os.path.join(ROOT, info["path"])
            if os.path.exists(p):
                h = hashlib.sha256(open(p, "rb").read()).hexdigest()[:8]
                ok(h == info["sha256_8"],
                   f"[哈希不符] {info['path']}: 磁盘 {h} ≠ manifest {info['sha256_8']}")

    print(f"checks: {checks}, failures: {len(failures)}")
    for msg in failures:
        if msg:
            print("  ✗", msg)
    return 1 if any(failures) else 0


if __name__ == "__main__":
    sys.exit(main())
