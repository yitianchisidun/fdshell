"""Check native text coverage, local transmission and curvature in captured frames."""
import argparse
import json
from pathlib import Path

import numpy as np

from compare_material import decode


def contrast(rgb):
    p = rgb.astype(float) / 255
    linear = np.where(p <= 0.04045, p / 12.92, ((p + 0.055) / 1.055) ** 2.4)
    return linear @ np.array([0.2126, 0.7152, 0.0722]) + 0.05


def label(frames, mode, percent):
    # Compare the same physical pixels. Estimate coverage independently per
    # row from the empty margins, so a transmitted gradient isn't counted as ink.
    scale = percent / 100
    w, h = round(432 * scale), round(52 * scale)
    def coverage(step):
        raw = decode(frames / f"type-{mode}-{percent}-{step}.png", 1, w, h)[0]
        r = raw[round(15 * scale):round(34 * scale),
                round(171 * scale):round(259 * scale), 0].astype(float)
        base = np.median(np.c_[r[:, :4], r[:, -4:]], axis=1, keepdims=True)
        stroke = r.max() if mode == "dark" else r.min()
        return ((r - base) / (stroke - base)).clip(0., 1.)

    still, held = coverage(2), coverage(18)
    def edges(c):
        return sum((np.diff(c, axis=i) ** 2).sum() for i in [0, 1])
    delta = np.abs(still - held)
    # A second resampling pass reduces high-frequency stroke energy.
    return dict(scale=percent, mode=mode, mae=round(float(delta.mean()), 5),
                p99=round(float(np.percentile(delta, 99)), 4),
                edge_ratio=round(float(edges(held) / edges(still)), 5),
                half_crossings=int(np.count_nonzero((still >= .5) != (held >= .5))))


def transmission(frames, mode):
    small = np.stack([decode(frames / f"incident-{mode}-{n}.png", 1, 864, 100)[0]
                      for n in range(19, 25)])
    def change(frame):
        return int(np.abs(frame.astype(int) - small[0])[22:75, 118:315].max())
    distant = max(change(small[n]) for n in (1, 2, 3, 5))
    backdrop = contrast(small[4, 50, 125])
    strokes = contrast(small[4, 37:65, 130:185])
    ratio = strokes.max()/backdrop if mode == "dark" else backdrop/strokes.min()
    stripe = decode(frames / f"through-{mode}-10.png", 1, 864, 676)[0].astype(int)
    width = ((stripe[10:89, 186:268, 2] - stripe[10:89, 186:268, 0]) > 18).sum(1)
    return dict(mode=mode, distant=distant, contrast=round(float(ratio), 3),
                top=int(width[:11].max()), centre=int(np.median(width[30:50])),
                bottom=int(width[-11:].max()), narrowest=int(width.min()))


def sweep(frames, mode):
    """Measure the highlight outside the text and the leading checkmark."""
    batch = decode(frames / f"audit-{mode}-%d.png", 71, 360, 573)
    values = []
    for index in (*range(15, 24), *range(42, 51)):
        # Keep away from both glyphs and curvature at the rounded ends.
        levels = batch[index, 300:480, 38:44].astype(float).mean(axis=(1, 2))
        selected = levels < 241 if mode == "light" else levels > 43
        runs = np.diff(np.r_[0, selected, 0])
        start, end = max(zip(np.where(runs == 1)[0], np.where(runs == -1)[0]),
                         key=lambda pair: pair[1] - pair[0])
        if not 25 <= end - start <= 46:
            raise ValueError(f"invalid highlight height in {mode} frame {index}")
        values.append(float(300 + (start + end) / 2))
    up, down = np.split(np.array(values), 2)
    steps = np.concatenate((-np.diff(up), np.diff(down)))
    if steps.min() < 3 or steps.max() > 16 or np.max(np.abs(up - down[::-1])) > 4:
        raise ValueError(f"highlight stalled, jumped, or reversed in {mode}")
    # This trace renders two different picker entry points side by side.
    # Sample the neutral gaps between the text and each chevron, then check
    # both directions as the highlight crosses and clears the same strokes.
    idle = batch[0].astype(float)
    picker = idle[24:36, 103:121].mean(axis=(0, 1))
    adjacent = idle[24:36, 248:261].mean(axis=(0, 1))
    mismatch = np.abs(picker - adjacent).max()
    if mismatch > 1:
        raise ValueError(f"selector surfaces diverged in {mode}")
    drag = batch[[*range(16, 24), *range(43, 51)]].astype(float)
    neighbour = np.abs(drag[:, 10:50, 160:292] - idle[10:50, 160:292]).max()
    if neighbour > 1:
        raise ValueError(f"adjacent selector changed during drag in {mode}")

    def spread(i):
        crop = batch[i, 330:450, 45:132].astype(float)
        return int(np.abs(crop[..., 0] - crop[..., 2]).max())

    crossing = [spread(i) for i in (17, 21, 44, 48)]
    aligned = [spread(i) for i in (19, 46)]
    if min(crossing) <= max(aligned) + 3 or max(crossing) > 65:
        raise ValueError(f"check moving picker spectrum {mode} {crossing} {aligned}")
    # Two letter runs straddle the shoulder at the same physical locations
    # in opposite directions. Compare the distribution of stroke coverage
    # to a centred frame, with the local background removed per scan line.
    def contour(i, y):
        row = batch[i, y-16:y+16].astype(float)
        base = np.percentile(row[:, 46:132, 1], 10 if mode == "dark" else 90,
                             axis=1, keepdims=True)
        ink = (row[:, 46:132, 1]-base) * (1 if mode == "dark" else -1)
        hist = np.maximum(0, ink - 6).sum(axis=1)
        if hist.sum() < 2000:
            raise ValueError(f"missing menu lettering in {mode} frame {i}")
        bounds = np.cumsum(hist) / hist.sum()
        return hist.sum(), np.interp(np.arange(.1, 1., .1), bounds, np.arange(len(hist)))

    traces = []
    for i, y in ((17, 390), (21, 350), (44, 350), (48, 390)):
        area = batch[i, 330:450, 46:132].astype(float)
        count = int((np.abs(area[:, :, 0] - area[:, :, 2]) > 20).sum())
        ratios, offsets = [], []
        for ly in (y, y+40):
            reference, still = contour(19 if i < 30 else 46, ly)
            total, shifted = contour(i, ly)
            ratios.append(round(float(total/reference), 3))
            offsets.append(round(float(np.max(np.abs(shifted - still))), 3))
        traces.append(dict(frame=i, colour_pixels=count, ink_ratios=ratios, shift_px=offsets))
        if count < 175 or min(ratios) < .68 or max(ratios) > 1.35:
            raise ValueError(f"insufficient dispersion or clipped menu stroke in {mode}: {traces[-1]}")
        if min(offsets) < .65 or max(offsets) > 3.5:
            raise ValueError(f"unexpected refraction in {mode}: {traces[-1]}")
    if max(aligned) > 18:
        raise ValueError(f"colour left on stationary text in {mode}: {aligned}")
    return dict(mode=mode, upward=up.tolist(), downward=down.tolist(), traces=traces,
                max_step=float(steps.max()), min_step=float(steps.min()),
                mismatch=float(mismatch), neighbour=float(neighbour),
                crossing=crossing, aligned=aligned,
                max_roundtrip_error=float(np.max(np.abs(up - down[::-1]))))


def quick_reference(frames):
    # The compound editor fills its parent clip. An outside stroke loses
    # both side edges while retaining the visually misleading top/bottom.
    image = decode(frames / "mqtt-637.png", 1, 637, 540)[0].astype(float)
    accent = image[:, :, 2] - image[:, :, 0] > 75
    left = np.any(accent[128:145, 30:33], axis=1)
    right = np.any(accent[128:145, 604:607], axis=1)
    if not (left.all() and right.all()):
        raise ValueError("quick reference focus clipped")
    return dict(left=int(left.sum()), right=int(right.sum()))


def spectral_response(frames, mode):
    """Four real crossings, an untouched title, a clean release and no phantom bars."""
    def snapshot(i):
        return decode(frames / f"contact-{mode}-{i}.png", 1, 552, 184)[0].astype(int)
    baseline = snapshot(3)
    y, x = np.ogrid[:184, :552]
    blank = (x < 220) | (x > 330) | (y < 70) | (y > 114)
    empty = int(np.ptp(baseline[blank], axis=1).max())
    points = [(108, 92), (444, 92), (276, 44), (276, 140)]
    sides = []
    for i, (cx, cy) in enumerate(points, 4):
        image = snapshot(i)
        roi = (abs(x - cx) <= 28) & (abs(y - cy) <= 28)
        chroma = np.ptp(image[roi], axis=1)
        sides.append(dict(pixels=int((chroma > 17).sum()), peak=int(chroma.max()),
                          spill=int(np.abs(image[~roi] - baseline[~roi]).max())))
    cleared = int(np.abs(snapshot(11) - baseline).max())
    gaps = []
    for step in (18, 70):
        raw = decode(frames / f"stroke-{mode}-{step}.png", 1, 864, 120)[0].astype(int)
        gaps.extend(int(np.ptp(band[:, 150:390], axis=2).max())
                    for band in (raw[10:25], raw[75:89]))
    result = dict(mode=mode, sides=sides, empty=empty, gaps=gaps, cleared=cleared)
    if max(empty, *gaps) > 10 or cleared or any(s["pixels"] < 12 or s["spill"] for s in sides):
        raise ValueError(f"missing contact or stray colour: {result}")
    return result


def rail_response(frames):
    """Switch off the hairline with all foreground artwork kept in place."""
    def image(i):
        return decode(frames / f"artwork-dark-{i}.png", 1, 852, 300)[0].astype(int)
    lit, bare = image(33), image(34)
    if not np.array_equal(lit, image(18)):
        raise ValueError("same geometry produced a different lens on return")
    regions = []
    for rows in (slice(34, 68), slice(232, 266)):
        impact = np.ptp(lit[rows, 232:432], axis=2)
        blank = np.ptp(bare[rows, 232:432], axis=2)
        regions.append(dict(lit_pixels=int((impact > 17).sum()), maximum=int(impact.max()),
                            blank_peak=int(blank.max())))
    centre = int(np.abs(lit[78:222, 255:326] - bare[78:222, 255:326]).max())
    if centre or any(r["lit_pixels"] < 100 or r["maximum"] > 52 or r["blank_peak"] > 6
                     for r in regions):
        raise ValueError(f"rail reflection lost, excessive or persistent: {regions}, {centre}")
    return dict(rails=regions, centre=centre)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frames", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    modes = ("light", "dark")
    labels = [label(args.frames, mode, p) for mode in modes for p in (100, 125, 150, 175, 200)]
    colours = [transmission(args.frames, mode) for mode in modes]
    for row in labels + colours:
        print(row)
    args.report.write_text(json.dumps(dict(labels=labels, colours=colours,
                                      movement=[sweep(args.frames, m) for m in modes],
                                      spectral=[spectral_response(args.frames, m) for m in modes],
                                      rail=rail_response(args.frames), focus=quick_reference(args.frames)), indent=2,
                                      allow_nan=False) + "\n", encoding="utf-8")
    if any(row["mae"] > .02 or abs(row["edge_ratio"]-1) > .05 for row in labels):
        raise SystemExit("unexpected change in stationary glyph coverage")
    if any(row["distant"] > 1 or row["contrast"] < 4.5 or not row["narrowest"]
           or min(row["top"], row["bottom"]) <= row["centre"] for row in colours):
        raise SystemExit("check contrast, colour spill and transmission")


if __name__ == "__main__":
    main()
