"""Measure offline native CPU frames including mesh generation. No user vault or network."""
import argparse
import os
from pathlib import Path
import re
from statistics import median
import subprocess

ROW = re.compile(r"PERF ([\w-]+) scale=([\d.]+) p50=(\d+) p95=(\d+) max=(\d+) us")


def run():
    result = subprocess.run(
        ["cargo", "test", "--locked", "--release", "-p", "fdshell-app", "--bin",
         "fdshell-app", "--", "frame_probe", "--nocapture", "--test-threads=1"],
        cwd=Path(__file__).resolve().parents[1],
        env={**os.environ, "FDSHELL_PERF": "1"},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=900,
        encoding="utf-8", errors="replace",
    )
    if result.returncode:
        raise SystemExit(result.stdout[-2400:])
    rows = {}
    for name, scale, mid, tail, peak in ROW.findall(result.stdout):
        key = name, scale
        if key in rows:
            raise SystemExit(f"Duplicate sample {key}")
        rows[key] = int(mid), int(tail), int(peak)
    if not rows or any((name, scale) not in rows for name, _ in rows for scale in ("1", "1.5")):
        raise SystemExit("Missing native frame samples")
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=3, choices=range(1, 11))
    args = parser.parse_args()
    samples = [run() for _ in range(args.runs)]
    keys = samples[0].keys()
    if any(sample.keys() != keys for sample in samples):
        raise SystemExit("Frame cases changed during measurement")
    print("case\tscale\tmedian_p50_us\tmedian_p95_us\tworst_frame_us")
    for key in sorted(keys):
        mid, tail, peak = zip(*(sample[key] for sample in samples))
        print(*key, median(mid), median(tail), max(peak), sep="\t")


if __name__ == "__main__":
    main()
