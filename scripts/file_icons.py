"""Rebuild the offline atlas from a verified Devicon 2.18.0 npm tarball."""
import base64
import hashlib
from pathlib import Path
import sys
import tarfile

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[1]
UI = ROOT / "crates/app/src/ui"
SHA = "jmLZPdTfO9d0GlnTX8Qw2SxZj71My6WAVEZtgmWErVju/uSUqmk2hxKzXo9Pw7IfqV9PEwcOKrywZA1etryRPA=="
archive = Path(sys.argv[1])
if base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode() != SHA:
    raise SystemExit("Expected devicon-2.18.0.tgz from registry.npmjs.org/devicon")
names = sorted({row.split()[3][1:] for row in (UI / "file_types.txt").read_text().splitlines()
                if row.split()[3].startswith("@")})
with tarfile.open(archive) as package:
    def read(filename):
        return package.extractfile("package/" + filename).read()
    license_text = read("LICENSE").decode()
    icons = [base64.b64encode(read(f"icons/{n}/{n}-original.svg")).decode() for n in names]

with sync_playwright() as api:
    browser = api.chromium.launch(channel="msedge")
    page = browser.new_page()
    page.route("**/*", lambda r: r.abort())
    result = page.evaluate("""async icons => {
        const canvas=document.createElement("canvas");
        canvas.width=8*48;
        canvas.height=Math.ceil(icons.length/8)*48;
        const ctx=canvas.getContext("2d");
        for (const [i,data] of icons.entries()) {
            const image=new Image();
            image.src="data:image/svg+xml;base64,"+data;
            await image.decode();
            const x=(i%8)*48, y=Math.floor(i/8)*48;
            ctx.drawImage(image,x+2,y+2,44,44);
            if(!ctx.getImageData(x,y,48,48).data.some(v=>v)) throw Error("Empty icon "+i);
        }
        return canvas.toDataURL("image/png").split(",")[1];
    }""", icons)
    browser.close()
(UI / "file_icons.png").write_bytes(base64.b64decode(result))
(UI / "file_icons.txt").write_text(" ".join(names),encoding="utf8")
(ROOT / "bin/devicon-LICENSE.txt").write_text(
    "Devicon 2.18.0 · https://github.com/devicons/devicon\n"
    "Marks identify file types only. All trademarks belong to their respective owners.\n"
    + "Original variants: " + ", ".join(names) + "\n\n" + license_text, encoding="utf8", newline="\n")
