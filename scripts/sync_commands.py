"""Synchronize the offline prototype's embedded catalogue with the Rust TSV."""

import argparse
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
HTML = ROOT / "docs/prototype.html"
TABLE = ROOT / "crates/catalog/src/commands.tsv"
USAGE = TABLE.with_name("usage.tsv")
LABELS = {
    "ssh": "SSH",
    "mysql": "MySQL",
    "postgres": "PostgreSQL",
    "dm": "达梦 DM8",
    "redis": "Redis",
    "mqtt": "MQTT",
    "kafka":"Kafka","rocketmq":"RocketMQ","rabbitmq":"RabbitMQ",
    "docker": "Docker",
}
BLOCK = re.compile(
    r"^([ \t]*)// fdshell reference begin[ \t]*\n.*?^[ \t]*// fdshell reference end",
    re.MULTILINE | re.DOTALL,
)


def embed(source):
    hints = {}
    for line in USAGE.read_text(encoding="utf-8").splitlines():
        driver, name, syntax, options, *detail = line.split("\t")
        if driver in ("mqtt","kafka","rocketmq","rabbitmq","dm") and (len(detail)!=2 or not all(detail)):
            raise ValueError(f"Missing example or source: {driver} {name}")
        if driver not in ("mqtt","kafka","rocketmq","rabbitmq","dm") and detail:
            raise ValueError(f"Unexpected columns: {name}")
        key = driver, name
        if key in hints or not syntax.strip() or not options.strip():
            raise ValueError(f"Invalid usage: {key!r}")
        hints[key] = syntax, options, detail
    data = {label: [] for label in LABELS.values()}
    seen = set()
    for line in TABLE.read_text(encoding="utf-8").splitlines():
        driver, name, group, desc, version = line.split("\t")
        key = driver, name
        if key in seen or not name.strip() or any(ord(c) < 32 for c in name):
            raise ValueError(f"Invalid command: {key!r}")
        seen.add(key)
        syntax, options, detail = hints.pop(key, ("", "", []))
        if driver in ("docker","mqtt","kafka","rocketmq","rabbitmq","dm") and not syntax:
            raise ValueError(f"Missing usage: {key!r}")
        data[LABELS[driver]].append([name, group, desc, version, syntax, options, *detail])
    if hints:
        raise ValueError(f"Unknown command for usage: {next(iter(hints))!r}")
    if not all(data.values()):
        raise ValueError("Missing command family")
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":"))
    payload = (
        payload.replace("<", r"\u003c").replace(">", r"\u003e").replace("&", r"\u0026")
    )
    payload = payload.replace("\u2028", r"\u2028").replace("\u2029", r"\u2029")

    def replacement(match):
        sep = "\n" + match[1]
        return match[1] + sep.join(
            (
                "// fdshell reference begin",
                "// prettier-ignore",
                f"const referenceData = {payload};",
                "// fdshell reference end",
            )
        )

    result, count = BLOCK.subn(replacement, source)
    if count != 1:
        raise ValueError("Expected one embedded catalogue")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    source = HTML.read_text(encoding="utf-8")
    result = embed(source)
    if result != source:
        if args.check:
            raise SystemExit(
                "Run python scripts/sync_commands.py to update the catalogue"
            )
        HTML.write_text(result, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
