"""Build the immutable DM8 runtime from a verified Temurin Windows JDK."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DRIVER = "DmJdbcDriver8-8.1.5.45.jar"
MAVEN = "https://repo.maven.apache.org/maven2/com/dameng/DmJdbcDriver8/8.1.5.45/"
DIST = ROOT / "dist"
RELEASE = "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1%2B2/"
JDK = "OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.zip"
SOURCE = "OpenJDK17U-jdk-sources_17.0.21.1_2.tar.gz"
ARCHIVE = "fdshell-dm-runtime-17.0.21.1_2-x64.zip"
LOCK = ROOT / "queuebridge/dm_runtime.json"
MODULES = "java.sql.rowset,java.desktop,java.management,jdk.crypto.ec,jdk.charsets,jdk.unsupported,jdk.localedata,jdk.crypto.mscapi,jdk.naming.dns,java.security.jgss"


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def obtain(url, dest, expected):
    if dest.is_file() and sha(dest) == expected:
        return
    dest.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        part = Path(tmp) / "download"
        with urllib.request.urlopen(url, timeout=120) as response, part.open("wb") as stream:
            if not response.url.startswith("https://"):
                raise ValueError("HTTPS required")
            shutil.copyfileobj(response, stream)
        if sha(part) != expected:
            raise ValueError(f"{dest.name} checksum mismatch")
        part.replace(dest)


def driver(out):
    obtain(MAVEN + DRIVER, out, "551cbdb59142af00841828a8737cbeae29bcb306db8e026686b580ae01b240db")
    with zipfile.ZipFile(out) as jar:
        license_text = jar.read("META-INF/license.txt").decode("ascii").replace("\r", "")
    if "\n".join(line.rstrip() for line in license_text.strip().splitlines()) not in (ROOT / "bin/dameng-LICENSE.txt").read_text(encoding="utf8"):
        raise ValueError("Missing DM JDBC redistribution terms")
    # The class path contains two verified archives, never a writable directory.
    with zipfile.ZipFile(out.with_name("dm-bridge.jar"), "w") as bridge:
        for name in ("DmBridge", "DmGreeting", "DmSocket", "DmTls", "DmProvider"):
            member = zipfile.ZipInfo(name + ".class")
            bridge.writestr(member, out.with_name(member.filename).read_bytes())


def runtime(cache, update_lock):
    obtain(RELEASE + JDK, cache / JDK, "eafba0944f777abdc74d5aad16049c9b5a1275b6ce99e2939ba9f7f3e6f08c87")
    obtain(RELEASE + SOURCE, cache / SOURCE, "8f1f079f28e006318c4f79f0736dbc1300cb4a07f8b7e3ff4d8efc3ef914ea73")
    DIST.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        with zipfile.ZipFile(cache / JDK) as archive:
            archive.extractall(tmp)
        jdk = Path(tmp) / "jdk-17.0.21.1+2"
        image = Path(tmp) / "runtime"
        subprocess.run([jdk / "bin/jlink.exe", "--add-modules", MODULES, "--no-header-files",
                        "--no-man-pages", "--strip-debug", "--compress=0", "--output", image],
                       check=True, timeout=180)
        (image / "SOURCE.txt").write_text(
            f"Eclipse Temurin 17.0.21.1+2 Windows x64, reduced via jlink.\n"
            f"Matching source: {RELEASE}{SOURCE}\n"
            f"Source archive also available alongside this component in fdshell releases.\n"
            f"Build: scripts/dm_bundle.py --runtime\nSee legal/ for license terms.\n", encoding="ascii", newline="\n")
        tree = hashlib.sha256()
        path = Path(tmp) / ARCHIVE
        with zipfile.ZipFile(path, "w") as archive:
            for entry in sorted(p.relative_to(image).as_posix() for p in image.rglob("*") if p.is_file()):
                item = image / entry
                tree.update(f"{sha(item)}  {entry}\n".encode())
                info = zipfile.ZipInfo(entry)
                info.create_system = 0
                info.external_attr = 32
                archive.writestr(info, item.read_bytes(), zipfile.ZIP_DEFLATED, 9)
        lock = {"tag": "v0.1.62", "file": ARCHIVE, "size": path.stat().st_size,
                "sha256": sha(path), "tree": tree.hexdigest()}
        if update_lock:
            LOCK.write_text(json.dumps(lock, indent=2) + "\n", encoding="ascii", newline="\n")
        if json.loads(LOCK.read_bytes()) != lock:
            raise ValueError(f"Different runtime image: {lock}")
        path.replace(DIST / ARCHIVE)
        shutil.copyfile(cache / SOURCE, DIST / SOURCE)
        print(lock)


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("--driver", type=Path)
    args.add_argument("--runtime", action="store_true")
    args.add_argument("--cache", type=Path, default=ROOT / "target/dm-bundle")
    args.add_argument("--update-lock", action="store_true")
    opt = args.parse_args()
    if opt.driver:
        driver(opt.driver)
    if opt.runtime:
        runtime(opt.cache.resolve(), opt.update_lock)
