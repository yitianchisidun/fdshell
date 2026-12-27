"""Inventory owned code and locate performance review candidates without logging source."""

import ast
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CHECKS = {
    "frame": r"request_repaint|requestAnimationFrame|setInterval|setTimeout|animate_bool",
    "wait": r"\.lock\(|\.recv\(|block_on\(|thread::sleep|\.wait\(|block_in_place|\.Lock\(|synchronized\s*\(|Thread\.sleep\(",
    "copy": r"\.clone\(|\.to_owned\(|\.to_vec\(|structuredClone|JSON\.stringify|\bcopy\(|\.toByteArray\(",
    "scan": r"\.iter\(|\.filter\(|\.sort|\.contains\(|querySelectorAll|\brange\s|\.stream\(|textureSample",
    "io": r"\.await\b|std::fs::|\.execute\(|\.query\(|fetch\(|localStorage|\.executeQuery\(|\.Read\(|\.Write\(",
    "task": r"spawn\(|spawn_blocking|create_task|threading\.Thread|\.abort\(|\bgo\s+\w+|new Thread\(",
}


def sources():
    for base in ("crates", "scripts", "docs", "queuebridge", "packaging"):
        for file in sorted((ROOT / base).rglob("*")):
            if file.suffix in (".rs", ".py", ".ps1", ".html", ".java", ".go", ".wgsl", ".wxs"):
                yield file
    yield ROOT / "index.html"


def main():
    patterns = {name: re.compile(regex) for name, regex in CHECKS.items()}
    counts = {}
    print("file\tlines\t" + "\t".join(CHECKS))
    for file in sources():
        name = file.relative_to(ROOT).as_posix()
        source = file.read_text(encoding="utf-8-sig")
        if file.suffix == ".py":
            ast.parse(source, filename=name)
        lines = source.splitlines()
        count, size = counts.get(file.suffix, (0, 0))
        counts[file.suffix] = count + 1, size + len(lines)
        cells = []
        for pattern in patterns.values():
            hits = [str(n) for n, line in enumerate(lines, 1) if pattern.search(line)]
            cells.append(",".join(hits))
        print(name, len(lines), *cells, sep="\t")
    for ext, (count, size) in sorted(counts.items()):
        print(f"{ext}: {count} files, {size} lines", file=sys.stderr)


if __name__ == "__main__":
    main()
