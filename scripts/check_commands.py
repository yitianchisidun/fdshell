"""Compare the embedded lookup with local reference snapshots, without network access.

Redis source https://raw.githubusercontent.com/redis/docs/refs/heads/latest/data/commands.json
PostgreSQL source https://www.postgresql.org/docs/18/sql-commands.html
MySQL statements https://docs.oracle.com/cd/E17952_01/mysql-8.4-en/sql-statements.html
Linux utilities https://raw.githubusercontent.com/coreutils/coreutils/master/build-aux/gen-lists-of-programs.sh
DM8 SQL https://eco.dameng.com/document/dm/zh-cn/pm/definition-statement.html
Docker CLI https://docs.docker.com/reference/cli/docker/

Pass previously reviewed snapshots via --redis and --postgres. Changes in the
upstream reference require review before refreshing names or version metadata.
"""

import argparse
import json
import re
from pathlib import Path

DATA = Path(__file__).resolve().parents[1] / "crates/catalog/src/commands.tsv"
HAN = r"[\u3400-\u9fff]"
ADJACENT = re.compile(rf"{HAN}[a-zA-Z0-9]|[a-zA-Z0-9]{HAN}")
REQUIRED_MEANING = {
    ("ssh", "chroot"): ("根目录", "运行"),
    ("postgres", "ALTER GROUP"): ("成员", "重命名"),
    ("dm", "IDENTITY"): ("自增", "标识列"),
    ("mysql", "SHOW CREATE TABLE"): ("表", "语句"),
    ("redis", "EXPIRE"): ("秒", "过期"),
    ("redis", "HGET"): ("字段", "值"),
    ("mqtt", "SUBSCRIBE"): ("订阅","过滤器"),
    ("mqtt", "PUBLISH"): ("发布","主题"),
    ("docker", "docker ps"): ("容器", "状态"),
}


def check_hint(driver: str, name: str, category: str, hint: str) -> None:
    """Reject category echoes, argument dumps and untranslated names."""
    text = hint.removeprefix("已弃用 · ")
    key = (driver, name)
    if (
        len(re.findall(HAN, text)) < 4
        or text in {name, category}
        or text.startswith(("GNU Coreutils · ", f"{category} · "))
        or re.search(r"(命令|参数)\s*·", text)
        or any(term not in text for term in REQUIRED_MEANING.get(key, ()))
    ):
        raise ValueError(
            f"{driver} {name}: expected a Chinese explanation of the operation"
        )
    if hint != hint.strip() or ADJACENT.search(hint):
        raise ValueError(f"{driver} {name}: check Chinese/Latin spacing in {hint!r}")


def main() -> None:
    parser = argparse.ArgumentParser(description="Check offline reference coverage")
    parser.add_argument("--redis", type=Path, help="Redis commands.json snapshot")
    parser.add_argument("--postgres", type=Path, help="PostgreSQL 18 SQL Commands HTML")
    args = parser.parse_args()
    rows = DATA.read_text(encoding="utf8").splitlines()
    names: dict[str, dict[str, str]] = {}
    for line in rows:
        driver, name, category, hint, version = line.split("\t")
        index = names.setdefault(driver, {})
        if name in index or not all((name, category, hint, version)):
            raise SystemExit(f"Invalid entry {driver} {name}")
        check_hint(driver, name, category, hint)
        index[name] = version
    for driver, name in REQUIRED_MEANING:
        if name not in names.get(driver, {}):
            raise SystemExit(f"Missing command {driver} {name}")
    for driver, minimum in {
        "mysql": 217,
        "postgres": 212,
        "dm": 46,
        "redis": 432,
        "ssh": 197,
        "mqtt": 24,
        "kafka":5,"rocketmq":5,"rabbitmq":5,
        "docker": 50,
    }.items():
        count = len(names[driver])
        if count < minimum:
            raise SystemExit(f"Check coverage for {driver}")
        print(driver, count)
    if args.redis:
        source = json.loads(args.redis.read_text(encoding="utf8"))
        expected = {name: value["since"] for name, value in source.items()}
        if expected != names["redis"]:
            raise SystemExit("Redis names or introduction versions differ")
        print("Matched Redis names and versions", len(expected))
    if args.postgres:
        commands = re.findall(
            r'<span class="refentrytitle"><a href="sql-[^"]*">([^<]*)</a>',
            args.postgres.read_text(encoding="utf8"),
        )
        if len(commands) < 183 or not set(commands).issubset(names["postgres"]):
            raise SystemExit("Check SQL command coverage and reference format")
        print("Matched PostgreSQL SQL commands", len(commands))


if __name__ == "__main__":
    main()
