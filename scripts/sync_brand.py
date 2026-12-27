"""Rebuild offline vector assets with the same local Edge used by check_preview.py."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import struct

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "crates/app/assets"
PREVIEW = ROOT / "docs/prototype.html"
SIZES = (16, 18, 24, 32, 40, 48)
SOURCES = ["mark.svg", "update.svg", "wordmark.svg", "symbols.txt"]
OUTPUTS = ["dm.png", "mqtt.png", "mark.rgba", "app.ico", "update.ico", "symbols.png", "wordmark.png"]


def read(name):
    return (ASSETS / name).read_text(encoding="utf8").strip()


def digest(name):
    data = (ASSETS / name).read_bytes()
    if name in SOURCES:
        data = data.replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()


def paths():
    rows = [line.split(" ", 1) for line in read("symbols.txt").splitlines()]
    symbols = dict(rows)
    if len(symbols) != len(rows) or len(set(symbols.values())) != len(rows):
        raise ValueError("Share an existing symbol instead of duplicating it")
    for name, path in rows:
        if not re.fullmatch("[a-z-]+", name) or not re.fullmatch(r"M[A-Za-z0-9 .-]+", path):
            raise ValueError(name)
    return symbols


def ico(frames):
    cursor = 6 + 16 * len(frames)
    index = bytearray(struct.pack("<3H", 0, 1, len(frames)))
    body = bytearray()
    for size, png in frames:
        index.extend(struct.pack("<4B2H2I", size % 256, size % 256, 0, 0, 1, 32,
                                 len(png), cursor + len(body)))
        body.extend(png)
    return index + body


def render(page, symbols):
    def raster(svg, width, height, raw=False):
        source = "data:image/svg+xml;base64," + base64.b64encode(svg.encode()).decode()
        data = page.evaluate("""async ([url,w,h,raw]) => {
            const image = new Image();
            image.src = url;
            await image.decode();
            const canvas = document.createElement("canvas");
            canvas.width = w;
            canvas.height = h;
            const c = canvas.getContext("2d");
            c.drawImage(image, 0, 0, w, h);
            if (!raw) return canvas.toDataURL().split(",")[1];
            const bytes = c.getImageData(0, 0, w, h).data;
            let result = "";
            for (let i=0; i<bytes.length; i+=4096)
                result += String.fromCharCode(...bytes.subarray(i, i+4096));
            return btoa(result);
        }""", [source, width, height, raw])
        return base64.b64decode(data)

    mark = read("mark.svg")
    yield "mark.rgba", raster(mark, 128, 128, True)
    yield "app.ico", ico([(n, raster(mark, n, n)) for n in (16, 24, 32, 48, 64, 128, 256)])
    yield "update.ico", ico([(n, raster(read("update.svg"), n, n)) for n in (16, 24, 32, 48, 64)])
    yield "wordmark.png", raster(read("wordmark.svg").replace("currentColor", "white"), 344, 82)
    rows = (len(symbols) + 9) // 10
    width, height = 10 * max(SIZES), rows * sum(SIZES)
    svg = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
           'fill="none" stroke="white" stroke-linecap="round" stroke-linejoin="round">']
    top = 0
    for size in SIZES:
        for i, (name, d) in enumerate(symbols.items()):
            x, y = i % 10 * size, top + i // 10 * size
            stroke = 2.8 if name.endswith("more") or name == "more-actions" else 1.9
            svg.append(f'<path transform="translate({x} {y}) scale({size/24})" '
                       f'stroke-width="{stroke}" d="{d}"/>')
        top += rows * size
    yield "symbols.png", raster("".join(svg) + "</svg>", width, height)


def preview(symbols):
    html = PREVIEW.read_text(encoding="utf8")
    replacements = {
        "brand": read("mark.svg") + read("wordmark.svg"),
        "symbols": "const sharedPaths = " + json.dumps(symbols, indent=2) + ";\n"
                   + 'const mqttLogo = "data:image/png;base64,'
                   + base64.b64encode((ASSETS / "mqtt.png").read_bytes()).decode() + '";\n'
                   + 'const dmLogo = "data:image/png;base64,'
                   + base64.b64encode((ASSETS / "dm.png").read_bytes()).decode() + '";',
        "favicon": '<link rel="icon" href="data:image/svg+xml;base64,'
                   + base64.b64encode(read("mark.svg").encode()).decode() + '">',
    }
    for name, value in replacements.items():
        start, end = (f"<!-- {name} -->", f"<!-- /{name} -->") if name != "symbols" else (
            "/* symbols */", "/* /symbols */")
        a, b = html.index(start) + len(start), html.index(end)
        html = html[:a] + "\n" + value + "\n" + html[b:]
    return html


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    symbols = paths()
    page = preview(symbols)
    manifest = ASSETS / "brand.sha256"
    if not args.check:
        from playwright.sync_api import sync_playwright
        with sync_playwright() as session:
            with session.chromium.launch(channel="msedge") as browser:
                for name, data in render(browser.new_page(), symbols):
                    (ASSETS / name).write_bytes(data)
        PREVIEW.write_text(page, encoding="utf8", newline="\n")
    checks = "".join(f"{digest(name)}  {name}\n" for name in SOURCES + OUTPUTS)
    if args.check:
        if checks != manifest.read_text() or page != PREVIEW.read_text(encoding="utf8"):
            raise SystemExit("Stale brand assets. Run python scripts/sync_brand.py")
    else:
        manifest.write_text(checks, encoding="ascii", newline="\n")
    print(f"Brand OK: {len(symbols)} symbols, {len(SIZES)} scales")


if __name__ == "__main__":
    main()
