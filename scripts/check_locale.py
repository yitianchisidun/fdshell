"""Fail when a literal UI localization call silently falls back to Chinese."""
from pathlib import Path
import re

src = Path(__file__).resolve().parents[1] / "crates/app/src"
catalog = src.joinpath("locale.rs").read_text(encoding="utf-8")
keys = set(re.findall(r'"([^"\n]+)"\s*=>', catalog))
missing = set()
for file in (src / "ui").rglob("*.rs"):
    text = file.read_text(encoding="utf-8")
    for key in re.findall(r'\bl\(\s*"([^"\n]*[\u4e00-\u9fff][^"\n]*)"\s*,?\s*\)', text):
        if key not in keys:
            missing.add(key)
if missing:
    raise SystemExit("Missing translations: " + ", ".join(sorted(missing)))
