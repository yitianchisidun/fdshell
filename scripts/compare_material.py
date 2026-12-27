"""Measure native capture against a matching reference recording.

This optional lab tool uses ffmpeg and numpy outside the build. It writes
numeric errors and image hashes only. Supply a local file or explicit URL.
"""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess

import numpy as np


def decode(path, count, width, height, seek=None, crop=None):
    cmd = ["ffmpeg", "-v", "error", "-nostdin"]
    if seek is not None:
        cmd.extend(["-ss", str(seek)])
    cmd.extend(["-i", str(path), "-an", "-frames:v", str(count)])
    if crop:
        cmd.extend(["-vf", f"crop={width}:{height}"])
    cmd.extend(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"])
    data = subprocess.check_output(cmd, timeout=120)
    return np.frombuffer(data, np.uint8).reshape(count, height, width, 3)


def registered(source, size, origin, ratio):
    # Fixed for the whole clip. No per-frame translation, color mapping,
    # time warping, masking out of text, or comparison to previous builds.
    w, h = size
    x = np.rint(origin[0] + (np.arange(w + 1) - w // 2) * ratio).astype(int)
    y = np.rint(origin[1] + (np.arange(h + 1) - h // 2) * ratio).astype(int)
    for frame in source:
        area = np.pad(frame, ((1, 0), (1, 0), (0, 0)))
        sums = area.cumsum(0, dtype=np.int64).cumsum(1)[y[:, None], x]
        total = np.diff(np.diff(sums, axis=0), axis=1)
        yield total / np.diff(x)[None, :, None] / np.diff(y)[:, None, None]



def profile(batch):
    """Track the neutral face and measure abrupt luminance steps in its middle."""
    points = []
    for i, image in enumerate(batch):
        gray = image.mean(axis=2)
        mask = np.maximum(gray[32], gray[66]) > 230.
        # Two fixed track endpoints exclude the surrounding canvas.
        gaps = np.unique(np.r_[np.nonzero(~mask)[0], 22, 458])
        left, right = max(zip(gaps, gaps[1:]), key=lambda pair: pair[1] - pair[0])
        if right - left < 64:
            raise ValueError("no registered plate in reference or test frame")
        # A high percentile reduces the influence of glyphs in the profile.
        column = np.percentile(gray[:, left + 24:right - 24], 78, axis=1)
        jump = np.abs(np.diff(column[26:74])).max()
        points.append(dict(frame=968+i, centre=(int(left)+int(right))/2,
                           span=int(right-left), top=round(float(column[32]), 2),
                           bottom=round(float(column[66]), 2), middle_jump=round(float(jump), 2)))
    return points


def compare_profile(truth, sample):
    reference, desktop = profile(truth), profile(sample)
    fields = ["centre", "span", "top", "bottom", "middle_jump"]
    errors = np.array([[abs(x[k]-y[k]) for k in fields] for x, y in zip(reference, desktop)])
    return dict(reference=reference, desktop=desktop, fields=fields,
                mean=errors.mean(axis=0).round(3).tolist(), maximum=errors.max(axis=0).round(3).tolist())


def score(reference, capture, output, kind, start, count, crop, size, origin, ratio):
    path = capture / ("switch-200-%d.png" if kind == "switch" else "segment-light-%d.png")
    original = decode(reference, count, *crop, seek=start, crop=True)
    sample = decode(path, count, *size, crop=kind == "switch")
    truth = np.stack(list(registered(original, size, origin, ratio)))
    errors = np.abs(sample - truth)
    rows = []
    index = int(np.ceil(start * 60))
    for number, values in enumerate(errors):
        rows.append(dict(index=index + number, mae=float(values.mean()),
                         p95=float(np.percentile(values, 95))))
    result = dict(kind=kind, reference_rgb=sha256(original).hexdigest(),
                  sample_rgb=sha256(sample).hexdigest(), mae=float(errors.mean()),
                  p95=float(np.percentile(errors, 95)), frames=rows)
    if kind == "segment":
        result["profile"] = compare_profile(truth, sample)
    dest = output / f"{kind}.json"
    # Avoid silently overwriting the previous take.
    with dest.open("x", encoding="utf-8") as f:
        json.dump(result, f, indent=2, allow_nan=False)
        f.write("\n")
    print(f"{kind}: {count} frames, MAE {result['mae']:.3f}, P95 {result['p95']:.3f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", help="reference 1920x1080, 60 fps (20.316667 seconds)")
    parser.add_argument("captures", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    args.report.mkdir(parents=True, exist_ok=True)
    inputs = (args.reference, args.captures, args.report)
    score(*inputs, "switch", 9.15, 34, (960, 540), (112, 64), (486, 271), 350 / 46)
    score(*inputs, "segment", 16.12, 38, (1680, 388), (480, 100), (840, 197.42), 3.42)


if __name__ == "__main__":
    main()
