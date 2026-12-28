"""Create verifiable portable Windows archives without loading executables into RAM."""
import argparse
from hashlib import file_digest
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

from build_installer import ROOT, VERSION


def sha(path):
    with path.open("rb") as handle:
        return file_digest(handle, "sha256").hexdigest()


def package(exe, destination):
    assets = ROOT / "bin"
    tools = {name: assets / name for name in
             ("docker.exe", "docker-buildx.exe", "docker-compose.exe")}
    subprocess.run([sys.executable, str(ROOT / "scripts/docker_tools.py"), "--check"], check=True)
    core = {"fdshell.exe": exe, "fdshell-mcp.exe": exe.with_name("fdshell-mcp.exe"),
            **{p.name: p for p in sorted(assets.glob("*-LICENSE.txt"))}}
    # Keeping all license files in core makes it possible to unpack the two
    # archives into a single directory in either order, without losing notices.
    bundles = {"portable": {**core, **tools}, "core": core,
               "docker-tools": {**tools, "docker-LICENSE.txt": core["docker-LICENSE.txt"]}}
    destination.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=destination) as run:
        for label, members in bundles.items():
            path = Path(run) / f"fdshell-{VERSION}-windows-x64-{label}.zip"
            with ZipFile(path, "w", ZIP_DEFLATED, compresslevel=9) as archive:
                for name, source in members.items():
                    archive.write(source, name)
            with ZipFile(path) as archive:
                if archive.namelist() != list(members):
                    raise ValueError("Unexpected archive entries")
                for name, source in members.items():
                    with archive.open(name) as entry:
                        if file_digest(entry, "sha256").hexdigest() != sha(source):
                            raise ValueError(name)
        for path in sorted(Path(run).glob("*.zip")):
            print(sha(path), path.name)
            path.replace(destination / path.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", type=Path, default=ROOT / "bin/fdshell.exe")
    args = parser.parse_args()
    package(args.exe.resolve(strict=True), ROOT / "dist")
