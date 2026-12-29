"""Create verifiable portable Windows archives without loading executables into RAM."""
import argparse
from hashlib import file_digest
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

from build_installer import ROOT, VERSION, verified_runtime, verify_build_paths


def sha(path):
    with path.open("rb") as handle:
        return file_digest(handle, "sha256").hexdigest()


def package(exe, destination):
    assets = ROOT / "bin"
    verify_build_paths(exe, exe.with_name("fdshell-mcp.exe"))
    tools = {name: assets / name for name in
             ("docker.exe", "docker-buildx.exe", "docker-compose.exe")}
    subprocess.run([sys.executable, str(ROOT / "scripts/docker_tools.py"), "--check"], check=True)
    runtime = verified_runtime()
    core = {runtime.name: runtime, "fdshell.exe": exe, "fdshell-mcp.exe": exe.with_name("fdshell-mcp.exe"),
            **{p.name: p for p in sorted(assets.glob("*-LICENSE.txt"))}}
    # Optional local archive, with the same components as the single installer.
    members = {**core, **tools}
    destination.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=destination) as run:
        path = Path(run) / f"fdshell-{VERSION}-windows-x64-portable.zip"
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
        print(sha(path), path.name)
        path.replace(destination / path.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", type=Path, default=ROOT / "bin/fdshell.exe")
    args = parser.parse_args()
    package(args.exe.resolve(strict=True), ROOT / "dist")
