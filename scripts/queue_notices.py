"""Collect notices from the actual Windows Go dependency graph."""
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[1]
modules = subprocess.check_output(
    ["go", "list", "-deps", "-f",
     "{{if .Module}}{{.Module.Path}} {{.Module.Version}}|{{.Module.Dir}}{{end}}", "."],
    cwd=root / "queuebridge", text=True, encoding="utf-8",
)
notices = []
for row in sorted(set(modules.splitlines())):
    if not row or row.startswith("fdshell/"):
        continue
    name, directory = row.split("|", 1)
    files = sorted(Path(directory).glob("LICENSE*"))
    if not files:
        raise SystemExit(f"Missing license for {name}")
    for file in files + sorted(Path(directory).glob("NOTICE*")):
        notices.extend([name, file.read_text(encoding="utf-8")])
goroot = subprocess.check_output(["go", "env", "GOROOT"], text=True).strip()
notices.extend(["Go runtime", (Path(goroot) / "LICENSE").read_text(encoding="utf-8")])
(root / "bin/queue-LICENSE.txt").write_text(
    "\n\n".join(line.strip() for line in notices) + "\n", encoding="utf-8", newline="\n")
