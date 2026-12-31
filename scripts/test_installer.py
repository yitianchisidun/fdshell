"""Exercise only a random, per-user MSI identity. Never launch or uninstall the real product."""
import argparse
import ctypes
import hashlib
import os
import secrets
import shutil
import subprocess
import tempfile
import winreg
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

from build_installer import build, Signing, ROOT, verified_runtime, verify_build_paths


def installed(name, value="Version"):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, rf"Software\{name}\Installer") as key:
            return winreg.QueryValueEx(key, value)[0]
    except FileNotFoundError:
        return None


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").digest()


def build_path_checks():
    with tempfile.TemporaryDirectory() as temp:
        binary = Path(temp) / "fixture.exe"
        binary.write_bytes(b"/cargo/registry/src/example.rs\0/fdshell/src/main.rs")
        verify_build_paths(binary)
        for path in (r"C:\Users\example\src", "D:/USERS/example/src", str(ROOT / "src")):
            for encoding in ("utf-8", "utf-16le"):
                binary.write_bytes(bytes(1024 * 1024 - 5) + path.encode(encoding))
                try:
                    verify_build_paths(binary)
                except ValueError:
                    continue
                raise AssertionError("Local source path accepted")
    print("PASS build path checks, including a split across two blocks")


def signing_checks():
    # No certificate or network is used. Exercise both verification gates.
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        exe = folder / "input.exe"
        exe.write_bytes(b"original")
        bridge = folder / "fdshell-mcp.exe"
        bridge.write_bytes(b"bridge")
        args = (exe, "AB" * 20, "https://timestamp.example.invalid")
        for bad in [(exe, "short", args[2]), (exe, args[1], "http://invalid")]:
            try:
                Signing(*bad)
            except ValueError:
                continue
            raise AssertionError("Incomplete signing options accepted")
        signing = Signing(*args)
        for fail in (1, 2, 3, 4):
            calls = []
            def simulated_run(command, **options):
                assert options["check"]
                if command[0] == "rustc":
                    Path(command[-1]).write_bytes(b"test helper")
                elif command[1] == "build":
                    Path(command[-1]).write_bytes(b"test msi")
                else:
                    calls.append((command[1], command[-1].suffix))
                    if len(calls) == fail * 2:
                        raise subprocess.CalledProcessError(1, command)

            with patch("subprocess.check_output", return_value="5.0.2+test"), \
                    patch("subprocess.run", side_effect=simulated_run):
                try:
                    build("wix", folder, executable=exe, signing=signing)
                except subprocess.CalledProcessError:
                    pass
                else:
                    raise AssertionError("Unverified package published")
            assert calls == [("sign", ".exe"), ("verify", ".exe"),
                             ("sign", ".exe"), ("verify", ".exe"),
                             ("sign", ".exe"), ("verify", ".exe"),
                             ("sign", ".msi"), ("verify", ".msi")][:fail * 2]
            assert not list(folder.glob("*.msi")) and exe.read_bytes() == b"original"
            assert bridge.read_bytes() == b"bridge"
    print("PASS invalid signing settings and simulated EXE/MSI verification failures")


def maintenance_checks():
    # Silent install tests cannot detect a missing full-UI maintenance path.
    ui = ET.parse(ROOT / "packaging/windows/ui.wxs")
    shows = {item.get("Dialog"): item.get("Condition", "")
             for item in ui.findall(".//{*}InstallUISequence/{*}Show")}
    assert shows["Maintenance"].startswith("Installed AND ")
    assert "NOT WIX_UPGRADE_DETECTED" in shows["Install"]
    assert "AND WIX_UPGRADE_DETECTED" in shows["Upgrade"]
    repair = ui.findall(".//{*}Control[@Id='Repair']/{*}Publish")
    assert [(p.get("Event"), p.get("Value")) for p in repair] == [
        ("ReinstallMode", "amus"), ("Reinstall", "ALL"), ("EndDialog", "Return")]
    assert ui.find(".//{*}Dialog[@Id='ConfirmRemove']") is not None
    status = ui.find(".//{*}Dialog[@Id='Working']/{*}Control[@Id='Status']/{*}Subscribe")
    assert status is not None and status.get("Event") == "ActionText" and status.get("Attribute") == "Text"
    stages = {item.get("Action"): item.get("Message") for item in ui.findall(".//{*}ProgressText")}
    assert all(stages.get(action) for action in (
        "InstallFiles", "CreateShortcuts", "RemoveExistingProducts", "RegisterProduct", "InstallFinalize"))
    print("PASS install, upgrade, maintenance and progress events")


def run(wix, executable):
    runtime = verified_runtime()
    build_path_checks()
    maintenance_checks()
    signing_checks()
    test_id = secrets.token_hex(6)
    name = f"fdshell-test-{test_id}"
    path = Path(os.environ["LOCALAPPDATA"]) / "Programs" / name
    start = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs" / f"{name}.lnk"
    assert not path.exists() and not start.exists() and not installed(name)
    with tempfile.TemporaryDirectory(prefix="fdshell-msi-test-") as temp:
        root = Path(temp)
        # Packaging can refresh bin/fdshell.exe during a maintenance test.
        exe = Path(shutil.copyfile(executable, root / "fdshell.exe"))
        bridge = Path(shutil.copyfile(executable.with_name("fdshell-mcp.exe"), root / "fdshell-mcp.exe"))
        expected_hash = digest(exe)
        # Rebuilding twice from the same bridge hides rollback failures. The
        # old package contains a different, never executed bridge payload.
        old = root / "old"
        old.mkdir()
        old_exe = Path(shutil.copyfile(exe, old / exe.name))
        old_bridge = old / bridge.name
        old_bridge.write_bytes(b"previous MCP bridge")
        assert digest(old_bridge) != digest(bridge)
        # Only the three isolated package builds can overlap. MSI actions stay serial.
        with ThreadPoolExecutor(max_workers=3) as pool:
            builds = (
                pool.submit(build, wix, root / "a", test_id, executable=old_exe),
                pool.submit(build, wix, root / "b", test_id, executable=exe),
                pool.submit(build, wix, root / "rollback", test_id, executable=exe, test_rollback=True),
            )
            one, two, fault = (task.result() for task in builds)
        installer = Path(os.environ["SystemRoot"]) / "System32/msiexec.exe"

        warnings = []
        def apply(action, package, *options):
            log = package.with_suffix(f".{secrets.token_hex(4)}.log")
            # Windows Installer expects quotes around just the property value.
            cmd = subprocess.list2cmdline([installer, action, package, "/qn", "/norestart", "/l*v", log])
            for option in options:
                key, value = option.split("=", 1)
                assert '"' not in value
                cmd += f' {key}="{value}"'
            result = subprocess.run(cmd,
                                    timeout=90, creationflags=subprocess.CREATE_NO_WINDOW)
            details = log.read_text(encoding="utf-16", errors="replace")
            if any(marker in details for code in ("1926", "1909")
                   for marker in (f"1: {code} ", f"错误 {code}", f"警告 {code}", f"Warning {code}", f"Error {code}")):
                warnings.append((action, package.parent.name, options))
                for line in details.splitlines():
                    if "1926" in line or "1909" in line:
                        print(line[:260])
            if package == fault:
                assert result.returncode == 1603 and "TestFail" in details
                return
            if result.returncode:
                raise RuntimeError(f"MSI {action} returned {result.returncode}, sample {name}")

        active = one
        try:
            apply("/i", one, "DESKTOPLINK=1")
            assert installed(name) and start.is_file() and installed(name, "Desktop") == "1"
            assert digest(path / "fdshell.exe") == expected_hash
            assert digest(path / bridge.name) == digest(old_bridge)
            notices = {f.name for f in (ROOT / "bin").glob("*-LICENSE.txt")}
            assert installed(name, "OfflineRuntime") == runtime.name
            assert digest(path / runtime.name) == digest(runtime)
            assert {"dameng-LICENSE.txt", "egui-glass-LICENSE.txt", "mqtt-LICENSE.txt", "mcp-LICENSE.txt", "queue-LICENSE.txt", "docker-LICENSE.txt"} <= notices
            assert {f.name for f in path.glob("*-LICENSE.txt")} == notices
            for notice in notices:
                assert digest(path / notice) == digest(ROOT / "bin" / notice)
            print("PASS per-user install, start menu, executable and notices")
            other = path / "unmanaged.txt"
            other.write_text("retain", encoding="ascii")
            original = {f.name: digest(f) for f in path.iterdir() if f.is_file()}
            apply("/i", fault)
            assert {f.name: digest(f) for f in path.iterdir() if f.is_file()} == original
            assert digest(path / "fdshell.exe") == expected_hash
            assert not list(path.glob("*.rollback"))
            assert digest(path / runtime.name) == digest(runtime)
            print("PASS interrupted replacement restores the complete previous payload")
            apply("/i", two)
            active = two
            assert digest(path / runtime.name) == digest(runtime)
            original[bridge.name] = digest(bridge)
            assert {f.name: digest(f) for f in path.iterdir() if f.is_file()} == original
            print("PASS upgrade replaces the bridge and preserves all other payloads")
            size_on_disk = ctypes.windll.kernel32.GetCompressedFileSizeW
            size_on_disk.argtypes = [ctypes.c_wchar_p, ctypes.c_void_p]
            size_on_disk.restype = ctypes.c_uint32
            files = [f for f in path.iterdir() if f.is_file() and f != other]
            logical = sum(f.stat().st_size for f in files)
            stored = sum(size_on_disk(str(f), None) for f in files)
            print(f"MSI {two.stat().st_size} bytes, installed {logical} bytes, stored {stored} bytes")
            assert installed(name) and start.is_file() and installed(name, "Desktop") == "1"
            assert digest(path / "fdshell.exe") == expected_hash
            assert other.read_text(encoding="ascii") == "retain"
            print("PASS same-version upgrade and preservation of unmanaged files")
        finally:
            if installed(name):
                apply("/x", active)
        assert not installed(name) and not start.exists() and not (path / "fdshell.exe").exists()
        assert not (path / bridge.name).exists()
        assert other.read_text(encoding="ascii") == "retain"
        other.unlink()
        path.rmdir()
        print("PASS uninstall leaves unrelated data intact")

        custom = root / "自定义 路径" / name
        active = one
        try:
            apply("/i", one, f"INSTALLFOLDER={custom}")
            assert Path(installed(name, "Path")) == custom and not path.exists()
            assert digest(custom / "fdshell.exe") == expected_hash
            apply("/i", two)
            active = two
            assert Path(installed(name, "Path")) == custom and not path.exists()
            assert digest(custom / "fdshell.exe") == expected_hash
            assert digest(custom / bridge.name) == digest(bridge)
            assert not list(custom.glob("*.rollback"))
            notice = custom / "image-LICENSE.txt"
            notice.unlink()
            image = custom / runtime.name
            image.unlink()
            apply("/i", two, "REINSTALL=ALL", "REINSTALLMODE=amus")
            assert digest(notice) == digest(ROOT / "bin" / notice.name)
            assert digest(image) == digest(runtime)
            apply("/i", two, "REINSTALL=Main", "REINSTALLMODE=amus")
            before = {f.name: digest(f) for f in custom.iterdir() if f.is_file()}
            apply("/fs", two)
            assert {f.name: digest(f) for f in custom.iterdir() if f.is_file()} == before
            assert start.is_file(), "Missing start menu shortcut after repair"
            assert digest(custom / "fdshell.exe") == expected_hash, "Repaired EXE differs from snapshot"
            apply("/fa", two)
            assert start.is_file()
            assert (custom / "fdshell.exe").exists() and not path.exists()
            assert digest(image) == digest(runtime)
            apply("/i", active, "REMOVE=Main")
            assert not installed(name)
        finally:
            if installed(name):
                apply("/x", active)
        assert not custom.exists() and not start.exists() and not installed(name, "Path")
        print("PASS custom Unicode path, upgrade, repair and uninstall")
        assert not warnings, warnings
        print("PASS no MSI 1926/1909 in installation, upgrade, repair or uninstall")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wix", default="wix")
    parser.add_argument("--exe", type=Path, default=ROOT / "bin/fdshell.exe")
    args = parser.parse_args()
    run(args.wix, args.exe.resolve(strict=True))
