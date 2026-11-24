"""图标预览拼版（仅为人工验收，不参与构建）。

用法：python preview.py            → 生成 assets/icons/preview/sheet-*.png
"""

from __future__ import annotations

import os
import sys

from PIL import Image, ImageDraw, ImageFont

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import paint  # noqa: E402
from paint import to_png  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "preview")
DARK = (30, 30, 34, 255)
LIGHT = (245, 246, 248, 255)


def checker(w: int, h: int, a=DARK, b=(42, 42, 48, 255), cell=8) -> Image.Image:
    im = Image.new("RGBA", (w, h), a)
    d = ImageDraw.Draw(im)
    for y in range(0, h, cell):
        for x in range(0, w, cell):
            if (x // cell + y // cell) % 2:
                d.rectangle([x, y, x + cell - 1, y + cell - 1], fill=b)
    return im


def paste(img: Image.Image, sheet: Image.Image, x: int, y: int):
    """把 img 叠到 sheet 的 (x,y) 处（Image 尺寸不同，必须显式 box）。"""
    assert x + img.width <= sheet.width and y + img.height <= sheet.height, (x, y, img.size)
    box = (x, y, x + img.width, y + img.height)
    sheet.alpha_composite(img, box[0:2])


def font(size: int):
    for name in ("segoeui.ttf", "arial.ttf"):
        p = os.path.join(os.environ.get("WINDIR", r"C:\Windows"), "Fonts", name)
        if os.path.exists(p):
            return ImageFont.truetype(p, size)
    return ImageFont.load_default()


def toolbar_sheet(size: int = 48, cols: int = 8) -> Image.Image:
    """逐尺寸的工具栏拼版：一行 8 个，带名字。用于检查"同一套语言"与 16 px 可辨度。"""
    import glyphs

    items = [(n, fn) for n, _zh, _g, fn in glyphs.ICONS]
    pad, cell, label_h = 10, size + 16, 16
    rows = (len(items) + cols - 1) // cols
    W = pad * 2 + cols * cell
    H = pad * 2 + rows * (cell + label_h)
    sheet = checker(W, H)
    d = ImageDraw.Draw(sheet)
    f = font(10 if size <= 24 else 11)
    shrunk = 0
    for i, (name, fn) in enumerate(items):
        r, col = divmod(i, cols)
        x = pad + col * cell + (cell - size) // 2
        y = pad + r * (cell + label_h)
        im = to_png(fn().raster(size), size)
        if im.getchannel("A").getextrema()[1] < 250:
            shrunk += 1
        paste(im, sheet, x, y)
        d.text((x - 2, y + size + 2), name[:14], fill=(180, 186, 198), font=f)
    print(f"  {size:>3}px: {len(items)} icons, {shrunk} with max alpha < 250")
    return sheet


def app_sheet() -> Image.Image:
    import glyph_app

    sizes = [256, 128, 64, 48, 32, 24, 16, 10]
    pad, gap, label_h = 16, 18, 20
    W = pad * 2 + sum(sizes) + gap * (len(sizes) - 1)
    H = pad * 2 + max(sizes) + label_h
    sheet = checker(W, H)
    d = ImageDraw.Draw(sheet)
    f = font(12)
    x = pad
    for s in sizes:
        im = to_png(glyph_app.build_app(s).raster(s), s)
        im.save(os.path.join(OUT, "_tmp_{}.png".format(s)))
        paste(im, sheet, x, pad + (max(sizes) - s) // 2)
        d.text((x, pad + max(sizes) + 4), f"{s}px", fill=(190, 190, 200), font=f)
        x += s + gap
    return sheet


def main():
    os.makedirs(OUT, exist_ok=True)
    app_sheet().save(os.path.join(OUT, "sheet-app.png"))
    for size, cols in ((48, 8), (24, 10), (16, 10)):
        toolbar_sheet(size, cols).save(os.path.join(OUT, f"sheet-toolbar-{size}.png"))
    print("wrote sheets →", OUT)


if __name__ == "__main__":
    main()
