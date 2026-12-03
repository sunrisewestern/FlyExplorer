#!/usr/bin/env python3
"""Downloads a curated subset of vscode-icons SVGs, rasterizes them at 64x64 RGBA
using macOS AppKit NSImage, packs them into assets/file_icons_atlas.png, and emits
the matching index table in src/file_icons_table.rs.
"""

import concurrent.futures
import io
import math
import os
import urllib.request
from AppKit import (
    NSBitmapImageRep,
    NSColor,
    NSCompositingOperationSourceOver,
    NSDeviceRGBColorSpace,
    NSGraphicsContext,
    NSImage,
)
from Foundation import NSData, NSMakeRect
from PIL import Image

BASE_URL = "https://raw.githubusercontent.com/vscode-icons/vscode-icons/master/icons/"
CELL = 64
PAD = 4
COLS = 10

ICONS = [
    "default_file",
    "file_type_rust",
    "file_type_js",
    "file_type_reactjs",
    "file_type_typescript",
    "file_type_reactts",
    "file_type_python",
    "file_type_go",
    "file_type_c",
    "file_type_cpp",
    "file_type_cheader",
    "file_type_swift",
    "file_type_java",
    "file_type_kotlin",
    "file_type_ruby",
    "file_type_php",
    "file_type_csharp",
    "file_type_lua",
    "file_type_r",
    "file_type_scala",
    "file_type_zig",
    "file_type_dart",
    "file_type_elixir",
    "file_type_haskell",
    "file_type_shell",
    "file_type_powershell",
    "file_type_bat",
    "file_type_wasm",
    "file_type_html",
    "file_type_css",
    "file_type_scss",
    "file_type_vue",
    "file_type_svelte",
    "file_type_json",
    "file_type_toml",
    "file_type_yaml",
    "file_type_xml",
    "file_type_ini",
    "file_type_dotenv",
    "file_type_sql",
    "file_type_sqlite",
    "file_type_graphql",
    "file_type_protobuf",
    "file_type_diff",
    "file_type_log",
    "file_type_markdown",
    "file_type_text",
    "file_type_pdf",
    "file_type_word",
    "file_type_excel",
    "file_type_powerpoint",
    "file_type_tex",
    "file_type_license",
    "file_type_image",
    "file_type_svg",
    "file_type_photoshop",
    "file_type_figma",
    "file_type_audio",
    "file_type_video",
    "file_type_font",
    "file_type_zip",
    "file_type_binary",
    "file_type_applescript",
    "file_type_plist",
    "file_type_key",
    "file_type_cert",
    "file_type_cargo",
    "file_type_docker",
    "file_type_git",
    "file_type_npm",
    "file_type_yarn",
    "file_type_pnpm",
    "file_type_makefile",
    "file_type_cmake",
    "file_type_gradle",
    "file_type_terraform",
    "file_type_nix",
    "file_type_eslint",
    "file_type_prettier",
    "file_type_vite",
    "file_type_webpack",
    "file_type_tailwind",
    "file_type_editorconfig",
    "file_type_csv",
    "file_type_archive",
    "file_type_dmg",
    "file_type_db",
    "file_type_lock",
    "file_type_config",
    "file_type_app",
]


def fetch_svg(name: str):
    url = f"{BASE_URL}{name}.svg"
    try:
        req = urllib.request.Request(url, headers={"User-Agent": "FlyExplorer-IconBuilder/1.0"})
        with urllib.request.urlopen(req, timeout=10) as resp:
            return name, resp.read(), None
    except Exception as e:
        return name, None, str(e)


def rasterize_svg(svg_bytes: bytes) -> Image.Image:
    nsdata = NSData.dataWithBytes_length_(svg_bytes, len(svg_bytes))
    img = NSImage.alloc().initWithData_(nsdata)
    if img is None:
        raise RuntimeError("NSImage failed to load SVG")
    draw_sz = CELL - PAD * 2
    rep = NSBitmapImageRep.alloc().initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel_(
        None, CELL, CELL, 8, 4, True, False, NSDeviceRGBColorSpace, 0, 0
    )
    ctx = NSGraphicsContext.graphicsContextWithBitmapImageRep_(rep)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.setCurrentContext_(ctx)
    NSColor.clearColor().setFill()
    src_size = img.size()
    w, h = float(src_size.width), float(src_size.height)
    if w > 0 and h > 0:
        scale = min(draw_sz / w, draw_sz / h)
        dw, dh = w * scale, h * scale
    else:
        dw, dh = draw_sz, draw_sz
    dx = (CELL - dw) / 2.0
    dy = (CELL - dh) / 2.0
    img.drawInRect_fromRect_operation_fraction_(
        NSMakeRect(dx, dy, dw, dh),
        NSMakeRect(0, 0, 0, 0),
        NSCompositingOperationSourceOver,
        1.0,
    )
    NSGraphicsContext.restoreGraphicsState()
    png_data = rep.representationUsingType_properties_(4, {})
    return Image.open(io.BytesIO(bytes(png_data))).convert("RGBA")


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as ex:
        results = list(ex.map(fetch_svg, ICONS))

    loaded = []
    missing = []
    for name, data, err in results:
        if data is None:
            missing.append((name, err))
            continue
        try:
            tile = rasterize_svg(data)
            loaded.append((name, tile))
        except Exception as e:
            missing.append((name, str(e)))

    if missing:
        print("Missing/skipped icons:", missing)

    rows = math.ceil(len(loaded) / COLS)
    atlas = Image.new("RGBA", (COLS * CELL, rows * CELL), (0, 0, 0, 0))
    for idx, (name, tile) in enumerate(loaded):
        r, c = divmod(idx, COLS)
        atlas.paste(tile, (c * CELL, r * CELL))

    os.makedirs(os.path.join(root, "assets"), exist_ok=True)
    atlas_path = os.path.join(root, "assets", "file_icons_atlas.png")
    atlas.save(atlas_path, "PNG", optimize=True)

    table_path = os.path.join(root, "src", "file_icons_table.rs")
    with open(table_path, "w") as f:
        f.write("// Auto-generated by scripts/build-file-icons.py — do not edit by hand.\n")
        f.write(f"pub const ATLAS_COLS: usize = {COLS};\n")
        f.write(f"pub const ATLAS_ROWS: usize = {rows};\n")
        f.write(f"pub const ATLAS_CELL: usize = {CELL};\n")
        f.write(f"pub const ICON_COUNT: usize = {len(loaded)};\n")
        for idx, (name, _) in enumerate(loaded):
            const_name = name.upper()
            f.write(f"pub const {const_name}: usize = {idx};\n")

    print(f"Packed {len(loaded)} icons into {atlas_path} ({atlas.size}) and wrote {table_path}")


if __name__ == "__main__":
    main()
