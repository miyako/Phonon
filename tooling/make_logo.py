#!/usr/bin/env python3
"""Make the release logo pair from assets/logo-source.png.

Writes assets/logo.png (512x512, 8-bit RGBA, no metadata) and assets/logo.svg (64x64 SVG
embedding exactly that PNG), then copies both into the component's Resources folder through
scripts/generate_icons.py, which validates them. Needs Pillow (development only):

    python3 -m pip install Pillow
    python3 tooling/make_logo.py [--root .] [--source assets/logo-source.png]

The artwork is cropped to a square around its subject: pixels that differ from the background
(sampled at the corners) are the subject, and --padding (default 0.06 of the subject's larger
side) is kept around it. Where the square reaches past the source, it is filled with the
background color. --no-crop keeps the whole source instead, centered on a transparent square.
"""
import argparse
import base64
import io
from pathlib import Path
import sys

SIZE = 512
SVG_SIZE = 64


def background(image):
    """The median color of the four corner patches."""
    patch = max(4, min(image.size) // 50)
    pixels = []
    for x, y in ((0, 0), (image.width - patch, 0), (0, image.height - patch), (image.width - patch, image.height - patch)):
        pixels += list(image.crop((x, y, x + patch, y + patch)).getdata())
    return tuple(sorted(channel)[len(channel) // 2] for channel in zip(*pixels))


def crop_to_subject(image, padding, threshold=40):
    """A square around everything that differs from the background by more than threshold."""
    from PIL import Image, ImageChops

    color = background(image)
    difference = ImageChops.difference(image, Image.new("RGBA", image.size, color)).convert("L")
    box = difference.point(lambda v: 255 if v > threshold else 0).getbbox()
    if box is None:
        return image
    left, top, right, bottom = box
    side = round(max(right - left, bottom - top) * (1 + 2 * padding))
    x = (left + right) // 2 - side // 2
    y = (top + bottom) // 2 - side // 2
    canvas = Image.new("RGBA", (side, side), color)
    canvas.paste(image, (-x, -y))
    return canvas


def make_png(source, crop=True, padding=0.06):
    from PIL import Image

    with Image.open(source) as image:
        image.load()
        image = image.convert("RGBA")
    if crop:
        image = crop_to_subject(image, padding)
    side = max(image.size)
    if image.width != image.height:
        canvas = Image.new("RGBA", (side, side), (0, 0, 0, 0))
        canvas.paste(image, ((side - image.width) // 2, (side - image.height) // 2))
        image = canvas
    if side != SIZE:
        # Lanczos for downscaling; bicubic would soften the line art more.
        image = image.resize((SIZE, SIZE), Image.Resampling.LANCZOS)
    buffer = io.BytesIO()
    # No pnginfo/ICC/EXIF: identical input gives identical bytes.
    image.save(buffer, format="PNG", optimize=True)
    return buffer.getvalue()


def make_svg(png):
    data = base64.b64encode(png).decode("ascii")
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
        f'width="{SVG_SIZE}" height="{SVG_SIZE}" viewport-fill-opacity="0">\n'
        f'  <image x="0" y="0" width="{SVG_SIZE}" height="{SVG_SIZE}" '
        f'xlink:href="data:image/png;base64,{data}"/>\n'
        "</svg>\n"
    ).encode("ascii")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--source", type=Path, help="default: <root>/assets/logo-source.png")
    parser.add_argument("--padding", type=float, default=0.06, help="margin around the subject, as a fraction of its size")
    parser.add_argument("--no-crop", action="store_true", help="keep the whole source image")
    args = parser.parse_args()
    root = args.root.resolve()
    source = args.source or root / "assets" / "logo-source.png"
    try:
        import PIL  # noqa: F401
    except ImportError:
        print("Pillow is required: python3 -m pip install Pillow", file=sys.stderr)
        return 1
    if not 0 <= args.padding <= 1:
        print("--padding must be between 0 and 1", file=sys.stderr)
        return 2
    png = make_png(source, crop=not args.no_crop, padding=args.padding)
    assets = root / "assets"
    (assets / "logo.png").write_bytes(png)
    (assets / "logo.svg").write_bytes(make_svg(png))
    sys.path.insert(0, str(root / "scripts"))
    import generate_icons

    resources = generate_icons.generate(root)
    print(f"assets/logo.png ({len(png)} bytes), assets/logo.svg -> {resources.relative_to(root)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
