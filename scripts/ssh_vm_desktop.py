"""Compile a disposable desktop copy with the same host pinning as the VM tests."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tomllib


def compile_tests(repo):
    result = subprocess.run(
        ["cargo", "test", "--locked", "-p", "fdshell-app", "--bin", "fdshell-app",
         "--no-run", "--message-format=json-render-diagnostics"],
        cwd=repo, check=True, stdout=subprocess.PIPE,
    )
    records = [json.loads(row) for row in result.stdout.splitlines()]
    tests = next(Path(row["executable"]) for row in records
                 if row["reason"] == "compiler-artifact" and row["target"]["name"] == "fdshell-app"
                 and row.get("executable") and row["profile"]["test"])
    return records, tests


def replace_once(path, old, new):
    text = path.read_text(encoding="utf8")
    if text.count(old) != 1:
        raise RuntimeError(f"Unexpected source layout in {path.name}, refusing to build")
    path.write_text(text.replace(old, new), encoding="utf8")


def desktop(repo, root, records):
    # Reuse Cargo's compiled libraries without writing a test binary to a release path.
    app = root / "app"
    source = repo / "crates" / "app"
    for folder in ("src", "assets"):
        shutil.copytree(source / folder, app / folder)
    adapter = app / "src" / "adapter.rs"
    for indent, line in [("", "pub(crate) mod ssh_vm;"), ("    ", "ssh_vm::secure(&mut command, p)?;")]:
        replace_once(adapter, f"{indent}#[cfg(test)]\n{indent}{line}", indent + line)
    main = app / "src" / "main.rs"
    signature = "fn main() -> eframe::Result {"
    replace_once(main, signature, signature + """
    if std::env::var_os("LOCALAPPDATA").as_deref() != Some(std::ffi::OsStr::new(env!("SSH_VM_DATA")))
        || adapter::ssh_vm::activate().is_err() {return Ok(());}
    """)
    manifest = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf8"))
    workspace = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf8"))["workspace"]
    deps = manifest["dependencies"] | manifest["target"]["cfg(windows)"]["dependencies"]
    direct = {name.replace("-", "_"): name for name in deps}
    env = dict(os.environ, CARGO_MANIFEST_DIR=str(app), SSH_VM_DATA=str(root / "desk"),
               CARGO_PKG_VERSION=workspace["package"]["version"], TEMP=str(root), TMP=str(root))
    exe = root / "ssh-desktop.exe"
    args = ["--crate-name", "fdshell_app", "--edition=" + workspace["package"]["edition"],
            "--crate-type=bin", "-Cdebuginfo=0", "-Ccodegen-units=32", "-o", str(exe), str(main)]
    externs = {}
    sha_candidates = set()
    for item in records:
        if item["reason"] == "build-script-executed":
            args.extend("-L" + p for p in item["linked_paths"])
            if "fdshell-app@" in item["package_id"]:
                out = Path(item["out_dir"])
                env["OUT_DIR"] = str(out)
                args.append("-Clink-arg=" + str(next(p for p in [out / "app.o", out / "app.res"] if p.is_file())))
        if item["reason"] != "compiler-artifact" or not item["filenames"]:
            continue
        path = Path(item["filenames"][0])
        if path.suffix not in {".rlib", ".dll"}:
            continue
        args.append("-Ldependency=" + str(path.parent))
        name = item["target"]["name"]
        if name not in direct:
            continue
        # Match direct dependencies when Cargo also resolved older transitive versions.
        version = workspace["dependencies"][direct[name]]
        if isinstance(version, dict):
            version = version.get("version", "")
        if version and not item["package_id"].split("@")[-1].startswith(version.lstrip("=")):
            continue
        if name == "sha2":
            sha_candidates.add(path)
        externs[name] = path
    if direct.keys() != externs.keys():
        raise RuntimeError(f"Missing dependencies: {direct.keys() - externs.keys()}")
    # Cargo may emit distinct build- and runtime-dependency artifacts for
    # the same sha2 version. Test type compatibility instead of trusting order.
    if len(sha_candidates) > 1:
        for path in sorted(sha_candidates):
            check = root / "types.rsp"
            flags = ["--edition=" + workspace["package"]["edition"], "--crate-name=fixture_types",
                     "--crate-type=lib", "--emit=metadata",
                     *(arg for arg in args if arg.startswith("-Ldependency=")),
                     "--extern", f"hmac={externs['hmac']}", "--extern", f"sha2={path}", "-"]
            check.write_text("\n".join(flags) + "\n", encoding="utf8")
            probe = subprocess.run(
                ["rustc", "@" + str(check)],
                cwd=root, env=env, stderr=subprocess.PIPE,
                input=b"pub fn check(_: Option<hmac::Hmac<sha2::Sha256>>) {}",
            )
            if probe.returncode == 0:
                externs["sha2"] = path
                break
        else:
            raise RuntimeError("No compatible runtime sha2 artifact for the SSH test desktop")
    for name, path in externs.items():
        args.extend(["--extern", f"{name}={path}"])
    response = root / "desktop.rsp"
    response.write_text("\n".join(args) + "\n", encoding="utf8")
    subprocess.run(["rustc", "@" + str(response)], cwd=root, env=env, check=True)
    return exe
