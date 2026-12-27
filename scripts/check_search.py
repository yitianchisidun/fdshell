"""Measure ink bounds in native search_capture frames without resampling them."""
import argparse
import json
import struct
from itertools import product
from pathlib import Path

import numpy as np

from compare_material import decode


def measure(file, mode, scale):
    w, h = struct.unpack(">II", file.read_bytes()[16:24])
    pixels = decode(file, 1, w, h)[0]
    ink = (pixels.max(axis=2) > 120 if mode == "dark" else pixels.min(axis=2) < 158)

    def span(y, start, end, radius):
        x = round(start * scale)
        region = ink[round((y-radius)*scale):round((y+radius)*scale), x:round(end*scale)]
        xs = np.nonzero(region)[1] + x
        if not xs.size:
            raise ValueError(f"missing glyph at {file.name} row {y}")
        return int(xs.min()), int(xs.max())

    centers = []
    labels = []
    # Magnifier, All, SSH and the three fixed commands at the bottom.
    for y in (65, 102, 136, 523, 561, 599):
        left, right = span(y, 24, 48, 10)
        centers.append(round((left + right + 1) / (2 * scale), 2))
        labels.append(round(span(y, 48, 78, 9)[0] / scale, 2))
    if any(abs(x-36) > 0.75 for x in centers) or any(abs(x-51) > 1.25 for x in labels):
        raise ValueError(f"misaligned {file.name} {centers} {labels}")
    # The release notice sits on the top-right of the existing settings icon.
    # This is a fixture, and the same region must be clear without a release.
    marked = file.with_name(file.name.replace("-02.png", "-41.png"))
    target = decode(marked, 1, w, h)[0]

    def badge(image):
        patch = image[round(544*scale):round(562*scale), round(35*scale):round(52*scale)].astype(np.int16)
        return np.nonzero((patch[..., 0]-patch[..., 1] > 65) & (patch[..., 0]-patch[..., 2] > 50))

    ys, xs = badge(target)
    if badge(pixels)[0].size or xs.size < 50 * scale * scale:
        raise ValueError(f"missing or spurious update badge in {file.name}")
    center = (round(35 + (xs.min()+xs.max()+1)/(2*scale), 2),
              round(544 + (ys.min()+ys.max()+1)/(2*scale), 2))
    if abs(center[0]-43) > 1 or abs(center[1]-553) > 1.25:
        raise ValueError(f"misplaced badge in {file.name} {center}")
    return dict(frame=file.name, centers=centers, labels=labels, badge=center)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    results = []
    for scheme, pct, width in product(("light", "dark"), (100, 125, 150, 175, 200), (186, 226, 310)):
        path = args.frames / f"rail-{scheme}-{pct}-{width}-02.png"
        results.append(measure(path, scheme, pct / 100))
    print(json.dumps(results, indent=2))
