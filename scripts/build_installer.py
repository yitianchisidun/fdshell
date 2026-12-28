"""Package an existing Windows x64 build. No runtime installer dependencies."""
import argparse
import json
import os
import xml.etree.ElementTree as ET
from dataclasses import dataclass
import hashlib
import re
import shutil
import subprocess
import tempfile
import tomllib
from urllib.parse import urlsplit
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RELEASE = "1719d213d8cd"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf8"))["workspace"]["package"]["version"]


def write_icon(path):
    """Use the same multi-resolution icon as the desktop executable."""
    shutil.copyfile(ROOT / "crates/app/assets/app.ico", path)


@dataclass(frozen=True)
class Signing:
    tool: Path
    thumbprint: str
    timestamp: str

    def __post_init__(self):
        if not self.tool.is_absolute() or not self.tool.is_file():
            raise ValueError("Supply an absolute path to the Windows SDK SignTool")
        if not re.fullmatch("[0-9A-Fa-f]{40}", self.thumbprint):
            raise ValueError("Select the signing certificate by its SHA-1 thumbprint")
        url = urlsplit(self.timestamp)
        if url.scheme != "https" or not url.hostname or url.username is not None:
            raise ValueError("Supply an HTTPS timestamp URL without credentials")

    def apply(self, file):
        # The private key stays in the Windows certificate store or hardware provider.
        subprocess.run([self.tool, "sign", "/sha1", self.thumbprint, "/fd", "SHA256",
                        "/tr", self.timestamp, "/td", "SHA256", file], check=True, timeout=120)
        subprocess.run([self.tool, "verify", "/pa", "/tw", file], check=True, timeout=90)


def managed_files(wxs, runtime):
    """Compile exactly this edition's MSI file names into the rollback helper."""
    names = []
    for file in ET.parse(wxs).findall(".//{*}File"):
        if file.get("Id") == "DmRuntime":
            if not runtime:
                continue
            name = runtime.name
        else:
            name = file.get("Name") or Path(file.attrib["Source"]).name
        if not re.fullmatch(r"[a-zA-Z0-9_.+-]+\.(exe|txt|zip)", name) or name in names:
            raise ValueError(f"Invalid installer filename: {name}")
        names.append(name)
    if names[:1] != ["fdshell.exe"]:
        raise ValueError("Executable must be the first managed file")
    return ";".join(names)


def build(wix, destination, test_id=None, *, executable=ROOT / "bin/fdshell.exe", signing=None, test_rollback=False, offline=False):
    executable = executable.resolve(strict=True)
    bridge = executable.with_name("fdshell-mcp.exe").resolve(strict=True)
    version = subprocess.check_output([wix, "--version"], text=True, timeout=15)
    if not version.startswith("5.0.2+"):
        raise ValueError("Use WiX 5.0.2")
    family = test_id or RELEASE
    if not re.fullmatch("[a-f0-9]{12}", family) or test_id == RELEASE:
        raise ValueError("Invalid test id")
    name = f"fdshell-test-{test_id}" if test_id else "fdshell"
    source = ROOT / "packaging/windows"
    variant = "-offline" if offline else ""
    filename = f"{name}-{VERSION}{variant}-x64.msi"
    with tempfile.TemporaryDirectory(prefix="fdshell-build-") as folder:
        stage = Path(folder)
        icon = stage / "fdshell.ico"
        write_icon(icon)
        if signing:
            executable = Path(shutil.copyfile(executable, stage / "fdshell.exe"))
            signing.apply(executable)
            bridge = Path(shutil.copyfile(bridge, stage / bridge.name))
            signing.apply(bridge)
        runtime = None
        if offline:
            lock = json.loads((ROOT / "queuebridge/dm_runtime.json").read_bytes())
            runtime = ROOT / "dist" / lock["file"]
            with runtime.open("rb") as archive:
                if hashlib.file_digest(archive, "sha256").hexdigest() != lock["sha256"]:
                    raise ValueError("Unverified DM runtime")
        owned = managed_files(source / "fdshell.wxs", runtime)
        upgrade = stage / "upgrade.exe"
        subprocess.run(["rustc", "--edition=2024", "-C", "opt-level=s", "-C", "strip=symbols",
                        source / "upgrade.rs", "-o", upgrade], check=True, timeout=90,
                       env={**os.environ, "FDSHELL_MSI_FILES": owned})
        if signing:
            signing.apply(upgrade)
        definitions = {
            "UpgradeHelper": upgrade, "McpBridge": bridge,
            "Bin": ROOT / "bin", "Executable": executable, "Icon": icon, "Version": VERSION, "Name": name,
            "UpgradeCode": f"632253EC-4B9D-4AC0-BCE4-{family}",
            "AppGuid": f"EE1FFE10-3281-4758-B941-{family}",
            "MenuGuid": f"42B847CB-23D9-4E42-9301-{family}",
            "DesktopGuid": f"B8C8A7CE-2620-4E8E-8C9C-{family}",
        }
        if runtime:
            definitions["Runtime"] = runtime
            definitions["RuntimeName"] = runtime.name
            definitions["RuntimeGuid"] = f"BD217E9F-7D68-409D-8B08-{family}"
        args = [wix, "build", "-nologo", "-arch", "x64", "-wx", "-pdbtype", "none",
                "-intermediateFolder", stage]
        for key, value in definitions.items():
            args.extend(["-d", f"{key}={value}"])
        package = source / "fdshell.wxs"
        if test_rollback:
            if not test_id:
                raise ValueError("Rollback testing requires an isolated product")
            fault = '<CustomAction Id="TestFail" BinaryRef="UpgradeHelper" Execute="deferred" Impersonate="yes" ExeCommand="fail" Return="check" />'
            sequence = '<Custom Action="TestFail" After="InstallFiles" Condition="WIX_UPGRADE_DETECTED" />'
            xml = package.read_text(encoding="utf8").replace("<InstallExecuteSequence>", fault + "<InstallExecuteSequence>" + sequence)
            package = stage / "fault.wxs"
            package.write_text(xml, encoding="utf8")
        subprocess.run([*args, package, source / "ui.wxs", "-o",
                        stage / filename], check=True, timeout=360)
        if signing:
            signing.apply(stage / filename)
        destination.mkdir(exist_ok=True, parents=True)
        # Publish only complete packages, including across different volumes.
        output = destination / filename
        with tempfile.TemporaryDirectory(dir=destination) as publish:
            Path(shutil.copyfile(stage / filename, Path(publish) / filename)).replace(output)
        return output


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--wix", default="wix")
    args.add_argument("--exe", type=Path, default=ROOT / "bin/fdshell.exe")
    args.add_argument("--offline", action="store_true")
    args.add_argument("--sign", nargs=3, metavar=("SIGNTOOL", "THUMBPRINT", "TIMESTAMP_URL"))
    options = args.parse_args()
    signing = Signing(Path(options.sign[0]), *options.sign[1:]) if options.sign else None
    destination = ROOT / "dist"
    if signing:
        destination /= "signed"
    output = build(options.wix, destination, executable=options.exe, signing=signing, offline=options.offline)
    with output.open("rb") as package:
        print(output.name, hashlib.file_digest(package, "sha256").hexdigest())
