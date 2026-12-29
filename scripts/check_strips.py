"""Measure native selector images, including labels as short as one letter.

Uses the same optional test-only NumPy / ffmpeg toolchain as check_lens.py.
No app data, desktop capture, approximate alignment or image rescaling.
"""
import argparse
import json
from pathlib import Path
import subprocess

import numpy as np


def sequence(folder, key, mode, width, n):
    steps = (n - 1) * 8
    period = steps + 25
    frames = [side * period + i for side in (0, 1)
              for i in (2, *range(5, steps + 4), period - 1)]
    paths = [folder / f"matrix-{key}-{mode}-{frame}.png" for frame in frames]
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-threads", "1", "-f", "image2pipe",
         "-c:v", "png", "-i", "pipe:0", "-an", "-pix_fmt", "rgb24",
         "-f", "rawvideo", "pipe:1"],
        input=b"".join(p.read_bytes() for p in paths),
        stdout=subprocess.PIPE, check=True, timeout=40)
    return frames, np.frombuffer(raw.stdout, np.uint8).reshape(len(frames), 100, 2 * (width + 16), 3)


def inspect(folder, key, mode, width, labels):
    frames, rgb = sequence(folder, key, mode, width, len(labels))
    # The physically registered stop frames occur before and after each stroke.
    half = len(frames) // 2
    settle = max(int(np.max(np.abs(rgb[a].astype(np.int16) - rgb[b])))
                 for a, b in ((0, -1), (half - 1, half)))
    # Exclude top, bottom and shadows. The green-channel threshold covers
    # both the neutral and the blue selection ink at this scale.
    rows = rgb[:, 33:66, 19:-19, 1]
    ink = rows < 155 if mode == "light" else rows > 105
    cells = np.array_split(ink, len(labels), axis=2)
    counts = np.array([np.count_nonzero(c, axis=(1, 2)) for c in cells])
    reference = np.minimum(counts[:, :1], counts[:, half:half+1])
    if not np.all(reference):
        raise ValueError(f"missing idle label {key}-{mode}")
    ratios = counts / reference
    i, j = np.unravel_index(np.argmin(ratios), ratios.shape)
    return dict(control=key, mode=mode, frames=len(frames), rest_peak=settle,
                minimum_ratio=round(float(ratios[i, j]), 4), label=labels[i],
                frame=frames[j], ink=int(counts[i, j]), reference=int(reference[i, 0]))


def compare_wallpaper(folder, baseline, mode, width, labels):
    # The two centre crossings have the same lens geometry in either direction.
    # Check the actual shader output while ensuring the backdrop really changed.
    frames, paper = sequence(folder, "wallpaper-scope", mode, width, len(labels))
    _, clear = sequence(baseline, "wallpaper-scope", mode, width, len(labels))
    diff = np.abs(paper.astype(np.int16) - clear.astype(np.int16))
    center = diff.shape[2] // 2
    radius = width // 4
    for i in (len(frames) // 4, 3 * len(frames) // 4):
        lens = int(diff[i, 36:64, center-radius:center+radius].max())
        outside = int(diff[i, :8].max())
        print(mode, "frame", frames[i], "lens delta", lens, "backdrop delta", outside)
        if lens > 2 or outside <= 2:
            raise ValueError(f"check wallpaper and glass layers in {mode} frame {frames[i]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frames", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("--only")
    parser.add_argument("--baseline", type=Path,
                        help="Matching captures without wallpaper for wallpaper-scope")
    args = parser.parse_args()
    groups = json.loads(Path(__file__).with_name("selector_cases.json").read_text(encoding="utf-8"))
    records = [inspect(args.frames, key, mode, width, text.split("|"))
               for group in groups.values() for key, width, text, _ in group
               if not args.only or key == args.only
               for mode in ("light", "dark")]
    if args.baseline:
        if args.only and args.only != "wallpaper-scope":
            parser.error("--baseline requires wallpaper-scope")
        width, labels = next((width, text.split("|")) for group in groups.values()
                             for key, width, text, _ in group if key == "wallpaper-scope")
        for mode in ("light", "dark"):
            compare_wallpaper(args.frames, args.baseline, mode, width, labels)
    if not records:
        raise ValueError("no selectors")
    args.report.write_text(json.dumps(records, ensure_ascii=False, indent=2)+"\n", encoding="utf-8")
    print(len(records), "sequences,", sum(r["frames"] for r in records), "frames")
    print("weakest", min(records, key=lambda r: r["minimum_ratio"]))
    print("rest", max(records, key=lambda r: r["rest_peak"]))
    if any(r["minimum_ratio"] < .30 or r["rest_peak"] > 2 for r in records):
        raise SystemExit("check ink loss or unsettled selector")


if __name__ == "__main__":
    main()
