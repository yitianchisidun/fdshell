"""Repeat the isolated SFTP tests, compare capability paths and report medians."""
import argparse
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys

SCENARIOS = {
    "sftp": {},
    "copy": {"COPY_DATA": "1"},
    "copy+sha256": {"COPY_DATA": "1", "CHECK_FILE": "sha256"},
    "fallback": {"COPY_DATA": "1", "CHECK_FILE": "unsupported"},
}
METRICS = {
    "first_ms": r"first text (\d+) ms",
    "loaded_ms": r"full document (\d+) ms",
    "search_ms": r"search (\d+) ms",
    "saved_ms": r"verified archive save \d+ batches (\d+) ms",
}


def run(size, scenario):
    env = {k: v for k, v in os.environ.items() if not k.startswith("FDSHELL_TEST_")}
    options = {"DOCUMENT": "1", "DOCUMENT_MIB": str(size), **SCENARIOS[scenario]}
    env.update({"FDSHELL_TEST_" + k: v for k, v in options.items()})
    fixture = Path(__file__).with_name("test_ssh_loopback.py")
    result = subprocess.run(
        [sys.executable, "-B", "-X", "utf8", str(fixture)],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        encoding="utf-8", errors="replace", timeout=1150,
    )
    if result.returncode or "PASS approved" not in result.stdout:
        sys.stderr.write(result.stdout[-3000:])
        raise SystemExit(f"Failed scenario {scenario}")
    values = []
    for metric, pattern in METRICS.items():
        found = re.findall(r"^SFTP " + pattern, result.stdout, re.MULTILINE)
        if len(found) != 1:
            raise SystemExit(f"Missing or duplicate metric {metric}")
        values.append(int(found[0]))
    return values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mib", type=int, default=64, choices=(17, 32, 64))
    parser.add_argument("--runs", type=int, default=3, choices=range(1, 11))
    parser.add_argument("--only", choices=SCENARIOS)
    args = parser.parse_args()
    names = [args.only] if args.only else list(SCENARIOS)
    samples = {name: [] for name in names}
    print("mib", "scenario", "run", *METRICS, sep=",", flush=True)
    for n in range(args.runs):
        # Rotate the first scenario to reduce systematic order effects.
        i = n % len(names)
        for name in names[i:] + names[:i]:
            values = run(args.mib, name)
            samples[name].append(values)
            print(args.mib, name, n + 1, *values, sep=",", flush=True)
    for name in names:
        print(args.mib, name, "median", *map(median, zip(*samples[name])), sep=",")


if __name__ == "__main__":
    main()
