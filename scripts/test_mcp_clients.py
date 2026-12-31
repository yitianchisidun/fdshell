"""Isolated Windows MCP handshake test with installed clients. No account or model required."""
import argparse
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import tomllib

import test_mcp_codex


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tests", "app", "bridge", "claude", "workbuddy", "codex"):
        parser.add_argument("--" + name, required=True, type=lambda p: Path(p).resolve(strict=True))
    args = parser.parse_args()
    for client in ("claude", "workbuddy", "codex"):
        with TemporaryDirectory(prefix="fdshell-host-", ignore_cleanup_errors=True) as folder:
            root = Path(folder)
            allowed = {"SYSTEMROOT", "TEMP", "TMP", "PATH", "WINDIR", "SYSTEMDRIVE", "COMSPEC",
                       "PROGRAMFILES", "PATHEXT", "USERNAME", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE"}
            env = {k: v for k, v in os.environ.items() if k.upper() in allowed}
            env.update(LOCALAPPDATA=folder, APPDATA=folder, USERPROFILE=folder, HOME=folder,
                       FDSHELL_PIPE_FIXTURE=folder, FDSHELL_PIPE_BRIDGE=str(args.bridge),
                       CLAUDE_CONFIG_DIR=str(root / ".claude"), WORKBUDDY_CONFIG_DIR=str(root / ".workbuddy"),
                       CODEBUDDY_CONFIG_DIR=str(root / ".codebuddy"), DISABLE_TELEMETRY="1",
                       CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", HTTP_PROXY="http://127.0.0.1:9",
                       HTTPS_PROXY="http://127.0.0.1:9")
            case = "installed_client"
            if client == "workbuddy":
                env["FDSHELL_WORKBUDDY_CLI"] = str(args.workbuddy)
            elif client == "claude":
                env["FDSHELL_CLAUDE_EXE"] = str(args.claude)
            else:
                case = "codex_fixture"
            print("Testing", client, flush=True)
            check = subprocess.run([args.tests, "--ignored", "--exact", "mcp::transport::lab::" + case, "--nocapture"],
                           env=env, cwd=root, timeout=80, creationflags=subprocess.CREATE_NO_WINDOW,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            print(check.stdout.decode("utf-8", "replace"), flush=True)
            check.check_returncode()
            if b"1 passed" not in check.stdout:
                raise RuntimeError("The installed-client test was not executed")
            if client == "codex":
                config = tomllib.loads((root / "fixture.toml").read_text(encoding="utf-8"))
                sealed = config["mcp_servers"]["fdshell"]["env"]["FDSHELL_PAIRED_CONFIG"]
                test_mcp_codex.run(args, root, sealed)


if __name__ == "__main__":
    main()
