#!/usr/bin/env python3
"""Regenerate committed PoolAIDesk icons: pip install resvg-py==0.2.6 Pillow==12.3.0."""

import argparse
import io
import json
from pathlib import Path

import resvg_py
from PIL import Image


def render(source, size):
    return Image.open(io.BytesIO(resvg_py.svg_to_bytes(
        svg_string=source, width=size, height=size,
    ))).convert("RGBA")


def icons(root):
    source = (root / "res/poolai-logo.svg").read_text(encoding="utf-8")
    yield "flutter/assets/icon.svg", source.encode("utf-8")

    for path in ("res/icon.png", "res/mac-icon.png", "res/128x128@2x.png"):
        image = render(source, 256 if "128x128" in path else 1024)
        output = io.BytesIO()
        image.save(output, format="PNG")
        yield path, output.getvalue()
    yield "res/scalable.svg", source.encode("utf-8")

    sizes = (16, 24, 32, 48, 64, 128, 256)
    output = io.BytesIO()
    render(source, 256).save(
        output, format="ICO", sizes=[(size, size) for size in sizes],
        append_images=[render(source, size) for size in sizes[:-1]],
    )
    for path in ("res/icon.ico", "res/tray-icon.ico",
                 "flutter/windows/runner/resources/app_icon.ico"):
        yield path, output.getvalue()

    output = io.BytesIO()
    render(source, 1024).save(
        output, format="ICNS",
        append_images=[render(source, size) for size in (16, 32, 64, 128, 256, 512)],
    )
    yield "flutter/macos/Runner/AppIcon.icns", output.getvalue()

    # macOS uses alpha as a monochrome menu-bar template; an opaque logo is a solid square.
    for suffix, size, color in (("dark", 60, "black"), ("light", 48, "white")):
        image = render(source, size)
        mask = image.convert("L").point(lambda value: 255 if value >= 90 else 0)
        template = Image.new("RGBA", image.size, color)
        template.putalpha(mask)
        output = io.BytesIO()
        template.save(output, format="PNG")
        yield f"res/mac-tray-{suffix}-x2.png", output.getvalue()

    catalog = root / "flutter/ios/Runner/Assets.xcassets/AppIcon.appiconset"
    for entry in json.loads((catalog / "Contents.json").read_text())["images"]:
        if "filename" not in entry:
            continue
        size = round(float(entry["size"].split("x")[0]) * float(entry["scale"][:-1]))
        output = io.BytesIO()
        render(source, size).convert("RGB").save(output, format="PNG")
        yield str((catalog / entry["filename"]).relative_to(root)), output.getvalue()

    for density, size in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96),
                          ("xxhdpi", 144), ("xxxhdpi", 192)):
        for name in ("ic_launcher", "ic_launcher_round", "ic_launcher_foreground"):
            image = render(source, size)
            if name.endswith("foreground"):
                # Android adaptive icons reserve an inset inside a 108dp foreground.
                image = Image.new("RGBA", (round(size * 2.25),) * 2)
                image.alpha_composite(render(source, size), ((image.width - size) // 2,) * 2)
            output = io.BytesIO()
            image.save(output, format="PNG")
            yield f"flutter/android/app/src/main/res/mipmap-{density}/{name}.png", output.getvalue()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail if committed icons differ")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    args = parser.parse_args()
    stale = []
    count = 0
    for name, data in icons(args.root):
        path = args.root / name
        count += 1
        if args.check:
            if not path.is_file() or path.read_bytes() != data:
                stale.append(name)
        else:
            path.write_bytes(data)
    if stale:
        print("STALE_ICONS=" + str(len(stale)))
        print("\n".join(stale))
        return 1
    print(("VERIFIED_ICONS=" if args.check else "GENERATED_ICONS=") + str(count))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
