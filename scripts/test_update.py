"""End-to-end MSI handoff with a unique test product, no real user connections."""
import json
import os
import secrets
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

import build_installer
from test_installer import ROOT, digest, installed


def run():
    family = secrets.token_hex(6)
    name = "fdshell-test-" + family
    old, new = "0.1.64", "0.1.65"
    wix = shutil.which("wix")
    installer = Path(os.environ["SystemRoot"]) / "System32/msiexec.exe"
    assert wix and not installed(name)
    with tempfile.TemporaryDirectory(prefix="fdshell-upgrade-") as folder:
        root = Path(folder)
        target = root / "测试 用户" / name
        marker = root / "reopened.txt"
        # Redirect only the registry name for the isolated product at compile time.
        src = ROOT / "queuebridge/install_windows.go"
        alt = root / src.name
        original = src.read_text(encoding="utf8")
        key = r"Software\\fdshell\\Installer"
        assert original.count(key) == 1
        alt.write_text(original.replace(key, key.replace("fdshell", name)), encoding="utf8")
        overlay = root / "overlay.json"
        overlay.write_text(json.dumps({"Replace": {str(src): str(alt)}}), encoding="utf8")
        helper = root / "helper.exe"
        subprocess.run(["go", "build", "-overlay", overlay, "-o", helper, "."],
                       cwd=src.parent, check=True, timeout=180)
        dummy = root / "fdshell.exe"
        packages = {}
        prev = build_installer.VERSION
        try:
            for version in old, new:
                build_installer.VERSION = version
                subprocess.run(["rustc", "--edition=2024", f"--remap-path-prefix={ROOT}=/fdshell",
                                ROOT / "scripts/update_fixture.rs", "-o", dummy],
                               env={**os.environ, "TEST_VERSION": version}, check=True, timeout=60)
                shutil.copyfile(dummy, root / "fdshell-mcp.exe")
                packages[version] = build_installer.build(wix, root / version, family, executable=dummy)
        finally:
            build_installer.VERSION = prev
        cache = root / "cache"
        update = cache / "fdshell/updates" / f"fdshell-{new}-x64.msi"
        update.parent.mkdir(parents=True)
        shutil.copyfile(packages[new], update)
        plan = dict(Current=old, Version=new, Digest=digest(update).hex(), Size=update.stat().st_size)
        env = dict(os.environ, LOCALAPPDATA=str(cache), UPDATE_TEST_PLAN=json.dumps(plan),
                   UPDATE_TEST_MARKER=str(marker))
        try:
            cmd = subprocess.list2cmdline([installer, "/i", packages[old], "/qn", "/norestart"])
            subprocess.run(cmd + f' INSTALLFOLDER="{target}" DESKTOPLINK=0', check=True, timeout=180)
            assert installed(name) == old and Path(installed(name, "Path")) == target
            app = target / "fdshell.exe"
            subprocess.run([app, helper, "cancel"], env=env, check=True, timeout=30)
            assert installed(name) == old and not marker.exists()
            print("PASS cancel does not install or launch", flush=True)
            subprocess.run([app, helper], env=env, check=True, timeout=30)
            for _ in range(360):
                if marker.exists() and marker.read_text() == new:
                    break
                time.sleep(.5)
            else:
                raise AssertionError(f"no relaunch, installed version: {installed(name)}")
            assert installed(name) == new and Path(installed(name, "Path")) == target
            assert digest(app) == digest(dummy)
            print("PASS verified MSI upgrade and automatic relaunch", old, new, flush=True)
        finally:
            active = installed(name)
            if active in packages:
                subprocess.run([installer, "/x", packages[active], "/qn", "/norestart"],
                               check=True, timeout=180)
            assert not installed(name)


if __name__ == "__main__":
    run()
