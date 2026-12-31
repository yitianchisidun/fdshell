"""Fail on new local egui control forks. GPU captures verify actual rendering."""
from pathlib import Path
import json
import re
from collections import Counter
import sys

ROOT = Path(__file__).resolve().parents[1] / "crates/app/src"
# Only shared implementations can construct the corresponding native widget.
WIDGETS = re.compile(
    r"\b(?:ComboBox|Checkbox|CollapsingHeader|Modal|RadioButton|SelectableLabel|Slider|Button)\s*::\s*(?:new|from_\w+|selectable)\b"
    r"|\b(?:ui|col|slot|child)\s*\.\s*(?:button|small_button|selectable_label|selectable_value|checkbox|radio_value|radio|toggle_value|collapsing|text_edit_singleline|text_edit_multiline)\s*\("
)
# Windows, dialogs and popups must follow the same theme as controls.
SURFACES = re.compile(
    r"\begui\s*::\s*Window\s*::\s*new\b"
    r"|\bFrame\s*::\s*(?:window|popup|menu)\b"
    r"|\bVisuals\s*::\s*(?:light|dark)\b"
    r"|\.\s*(?:(?:window|menu)_corner_radius|(?:window|popup)_shadow)\s*=(?!=)"
)
EDITS = re.compile(r"\b(?:TextEdit::(?:singleline|multiline)|(?:crate::ui::)?theme::line_edit|DragValue::new)\s*\(")
WRAPPED = re.compile(r"(?:entry|number|inline_number)\(\s*(?:egui::)?$|form_lines\(\s*ui,\s*(?:egui::)?$")
# Editors supply their own cursor, scroll area, selection or syntax colouring.
# Require frame(false) as well as a known owner. New forms must use theme::entry.
COMPOUND = {
    "ui/controls.rs", "ui/check.rs", "ui/document.rs", "ui/queries.rs",
    "ui/redis_text.rs", "ui/sql_value.rs", "ui/viewer.rs", "ui/broker/view.rs",
    "ui/studio/objects/editor.rs", "ui/studio/inspector.rs", "ui/engine/deploy/editor.rs",
}


def inspect(name, source):
    yield from SURFACES.finditer(source)
    # Business modules choose a component. Only the theme owns its material.
    yield from re.finditer(r"\b(?:glass::(?:bed|segment_face|navigation_face|segment_end)|material::thumb)\s*\(", source)
    for match in WIDGETS.finditer(source):
        if name == "ui/controls.rs" and match[0] == "Button::new":
            continue  # QuietAction keeps native keyboard activation.
        yield match
    for match in EDITS.finditer(source):
        if match[0].startswith("TextEdit::singleline") and name not in COMPOUND:
            yield match
            continue
        if WRAPPED.search(source[max(0, match.start()-240):match.start()]):
            continue
        if name in COMPOUND and match[0].startswith("TextEdit"):
            tail = source[match.end():].split(";", 1)[0]
            if ".frame(false)" in tail:
                continue
        yield match


def main():
    for sample in ("egui::Window::new(label)", "Frame::\n popup(style)", "Visuals::dark()",
                   "v.menu_corner_radius = radius", "v.window_shadow = shadow", "Modal :: new(id)"):
        if not list(inspect("ui/sample.rs", sample)):
            sys.exit(f"shared theme check missed {sample}")
    if list(inspect("ui/sample.rs", "theme::dialog(ctx, id); theme::popup(ui); Window::new(ttl);")):
        sys.exit("shared theme check rejected a shared component or a non-UI type")
    cases = json.loads(Path(__file__).with_name("selector_cases.json").read_text(encoding="utf-8"))
    seen = set()
    errors = []
    for group in cases.values():
        for key, width, labels, kind in group:
            if key in seen or not re.fullmatch("[a-z-]+", key) or not width or "|" not in labels:
                errors.append(f"invalid selector fixture {key}")
            if kind not in ("preset", "segments"):
                errors.append(f"unknown selector kind {kind}")
            seen.add(key)
    cases.pop("variants")
    count = 0
    for path in sorted(ROOT.rglob("*.rs")):
        name = path.relative_to(ROOT).as_posix()
        if name == "ui/theme.rs" or name.startswith("ui/theme/"):
            continue
        source = path.read_text(encoding="utf-8")
        # Ignore test functions, preserving diagnostic line numbers.
        source = re.sub(r"(?ms)^([ \t]*)#\[test\].*?^\1\}", lambda m: "\n"*m[0].count("\n"), source)
        count += 1
        calls = Counter(re.findall(r"\btheme::(?:limited_)?(segments|presets)\(", source))
        fixtures = Counter("presets" if row[3] == "preset" else "segments"
                           for row in cases.pop(name, []))
        if calls != fixtures:
            errors.append(f"{name}: update scripts/selector_cases.json for {dict(calls)}")

        for m in inspect(name, source):
            line = 1 + source.count("\n", 0, m.start())
            errors.append(f"{name}:{line} use the shared UI controls for {m[0]}")
    if cases:
        errors.append(f"stale selector fixtures: {', '.join(cases)}")
    if errors:
        sys.exit("\n".join(errors))
    print(f"Shared controls checked in {count} Rust source files, {len(seen)} selector scenarios")


if __name__ == "__main__":
    main()
