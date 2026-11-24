"""
导出全部图标：PNG（@1x/@2x/@256）+ SVG + .ico + 预览拼版。

用法
----
    python export.py            # 全量导出到 assets/icons/
    python export.py --only new open save   # 只导出指定图标（调试用）

产物
----
    assets/icons/toolbar/<name>-24.png       工具栏 @1x（96 DPI）
    assets/icons/toolbar/<name>-48.png       工具栏 @2x（192 DPI / 200% 缩放）
    assets/icons/toolbar/<name>-16.png       最小尺寸（菜单、树、tab 上的小图标）
    assets/icons/toolbar/<name>.svg          矢量（与 PNG 同一份几何）
    assets/icons/app/app-<size>.png          应用图标各尺寸
    assets/icons/app/app.ico                 应用图标（多尺寸 ICO）
    assets/icons/doc/file-<size>.png         文件关联图标
    assets/icons/doc/projectdocs.ico         文件关联图标（多尺寸 ICO）
    assets/icons/doc/pd-mark.svg             文件关联图标的 SVG
    assets/icons/preview/*.png               拼版（人工验收）
    assets/icons/manifest.json               图标清单（名称/尺寸/用途/哈希），供构建与测试核对
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import glyphs  # noqa: E402
from paint import make_svg, to_png  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
TOOLBAR = os.path.join(ROOT, "toolbar")
APP = os.path.join(ROOT, "app")
DOC = os.path.join(ROOT, "doc")
PREVIEW = os.path.join(ROOT, "preview")

TOOLBAR_SIZES = (16, 24, 48)   # @1x=24、@2x=48、16=压缩场景
APP_SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
ICO_SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)


def ensure_dirs():
    for d in (TOOLBAR, APP, DOC, PREVIEW):
        os.makedirs(d, exist_ok=True)


def sha8(img) -> str:
    import io

    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    return hashlib.sha256(buf.getvalue()).hexdigest()[:8]


def render_png(canvas, size: int):
    return to_png(canvas.raster(size), size)


def export_toolbar(only: set[str] | None) -> list[dict]:
    import glyph_app
    import variants

    rows = []
    for name, zh, group, fn in glyphs.ICONS:
        if only and name not in only:
            continue
        canvas = fn()
        rec = {"name": name, "zh": zh, "group": group, "files": {}}
        for size in TOOLBAR_SIZES:
            img = render_png(canvas, size)
            path = os.path.join(TOOLBAR, f"{name}-{size}.png")
            img.save(path, optimize=True)
            rec["files"][f"{size}px"] = {
                "path": os.path.relpath(path, ROOT).replace("\\", "/"),
                "sha256_8": sha8(img),
            }
        # 浅色外观：Apple 要求同一图标在亮/暗两种工具栏上都可辨。
        # 只对「浅色笔画压在深/彩色底板上」的图标生成 —— 其余图标在两版下本来就一样。
        if name not in variants.SKIP:
            light = variants.light_variant(canvas)
            if variants.shape_differs(canvas, light):
                for size in TOOLBAR_SIZES:
                    img = render_png(light, size)
                    path = os.path.join(TOOLBAR, f"{name}-{size}-light.png")
                    img.save(path, optimize=True)
                    rec["files"][f"{size}px-light"] = {
                        "path": os.path.relpath(path, ROOT).replace("\\", "/"),
                        "sha256_8": sha8(img),
                    }
        svg_path = os.path.join(TOOLBAR, f"{name}.svg")
        with open(svg_path, "w", encoding="utf-8") as f:
            f.write(make_svg(canvas, f"ProjectDocs {zh} ({name})"))
        rec["files"]["svg"] = os.path.relpath(svg_path, ROOT).replace("\\", "/")
        rows.append(rec)
    return rows


def export_app() -> dict:
    import glyph_app

    files = {}
    for size in APP_SIZES:
        img = render_png(glyph_app.build_app(size), size)
        path = os.path.join(APP, f"app-{size}.png")
        img.save(path, optimize=True)
        files[f"{size}px"] = os.path.relpath(path, ROOT).replace("\\", "/")

    # ICO：每个尺寸单独渲染（小尺寸用简化构图，不是从 256 缩下来的）
    base = render_png(glyph_app.build(False), 256)
    base.save(os.path.join(APP, "app.ico"), format="ICO",
              sizes=[(s, s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)],
              append_images=[render_png(glyph_app.build(s <= 20), s)
                             for s in (16, 20, 24, 32, 40, 48, 64, 128)])
    files["ico"] = "app/app.ico"
    with open(os.path.join(APP, "app.svg"), "w", encoding="utf-8") as f:
        f.write(make_svg(glyph_app.build(False), "ProjectDocs"))
    files["svg"] = "app/app.svg"
    return files


def export_doc() -> dict:
    import glyph_doc

    files = {}
    for size in (16, 24, 32, 48, 64, 128, 256):
        img = render_png(glyph_doc.build_doc(size), size)
        path = os.path.join(DOC, f"file-{size}.png")
        img.save(path, optimize=True)
        files[f"{size}px"] = os.path.relpath(path, ROOT).replace("\\", "/")
    base = render_png(glyph_doc.build_doc(256), 256)
    base.save(os.path.join(DOC, "projectdocs.ico"), format="ICO",
              sizes=[(s, s) for s in ICO_SIZES],
              append_images=[render_png(glyph_doc.build_doc(s), s)
                             for s in ICO_SIZES[:-1]])
    files["ico"] = "doc/projectdocs.ico"
    with open(os.path.join(DOC, "file.svg"), "w", encoding="utf-8") as f:
        f.write(make_svg(glyph_doc.build_doc(256), "ProjectDocs document"))
    files["svg"] = "doc/file.svg"
    return files


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", nargs="*", help="只导出这些图标名")
    args = ap.parse_args(argv)

    ensure_dirs()
    only = set(args.only) if args.only else None
    toolbar = export_toolbar(only)
    manifest = {"toolbar": toolbar}
    if not only:
        manifest["app"] = export_app()
        manifest["doc"] = export_doc()

    mpath = os.path.join(ROOT, "manifest.json")
    if only and os.path.exists(mpath):
        with open(mpath, encoding="utf-8") as f:
            old = json.load(f)
        by = {r["name"]: r for r in old.get("toolbar", [])}
        by.update({r["name"]: r for r in toolbar})
        old["toolbar"] = [by[k] for k, *_ in glyphs.ICONS if k in by]
        manifest = old
    with open(mpath, "w", encoding="utf-8") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=2)
        f.write("\n")

    print(f"toolbar: {len(toolbar)} icons; manifest → {os.path.relpath(mpath, ROOT)}")


if __name__ == "__main__":
    main()
