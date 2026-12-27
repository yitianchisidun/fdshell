"""Synthetic history scaling check. No user data or network connections."""

import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from time import perf_counter_ns


def sample(call, repeats=250):
    times = []
    for n in range(repeats + 20):
        start = perf_counter_ns()
        call(n)
        if n >= 20:
            times.append((perf_counter_ns() - start) / 1_000_000)
    return round(sorted(times)[int(0.95 * repeats)], 4)


def run(db):
    db.executescript("""
        PRAGMA journal_mode=WAL;
        PRAGMA synchronous=FULL;
        PRAGMA cache_size=-8192;
        CREATE TABLE events(id INTEGER PRIMARY KEY, kind INTEGER, outcome INTEGER, summary TEXT);
        CREATE INDEX by_kind ON events(kind, id);
        CREATE INDEX by_result ON events(kind, outcome, id);
    """)
    print(
        sys.version.split()[0],
        sqlite3.sqlite_version,
        "p95 ms, pages of 50, 250 trials, WAL FULL",
        flush=True,
    )
    query = "SELECT id, kind, outcome, summary FROM events WHERE kind=? AND outcome=? AND id<? ORDER BY id DESC LIMIT 50"
    plan = db.execute("EXPLAIN QUERY PLAN " + query, (1, 1, 1000)).fetchall()
    assert any("by_result" in row[-1] for row in plan)

    def write(_):
        with db:
            db.execute(
                "INSERT INTO events(kind,outcome,summary) VALUES(1,1,?)", ("demo" * 32,)
            )

    for size in (1000, 100000, 1000000):
        current = db.execute("SELECT count(*) FROM events").fetchone()[0]
        while current < size:
            end = min(current + 5000, size)
            with db:
                db.executemany(
                    "INSERT INTO events VALUES(?,?,?,?)",
                    (
                        (i, i % 4, i % 3, "demo" * 32)
                        for i in range(current + 1, end + 1)
                    ),
                )
            current = end
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        recent = sample(
            lambda _: db.execute(
                "SELECT * FROM events ORDER BY id DESC LIMIT 50"
            ).fetchall()
        )
        filtered = sample(
            lambda n: db.execute(query, (n % 4, n % 3, size - n % 100)).fetchall()
        )
        history = sample(
            lambda n: db.execute(
                "SELECT * FROM events WHERE id<? ORDER BY id DESC LIMIT 50",
                (size // 2 - n % 100,),
            ).fetchall()
        )
        offset = sample(
            lambda n: db.execute(
                "SELECT * FROM events ORDER BY id DESC LIMIT 50 OFFSET ?",
                (size // 2 + n % 100,),
            ).fetchall(),
            50,
        )
        append = sample(write)
        print(
            size,
            "latest",
            recent,
            "filtered",
            filtered,
            "cursor",
            history,
            "offset",
            offset,
            "commit",
            append,
            flush=True,
        )


if __name__ == "__main__":
    with TemporaryDirectory(prefix="fdshell-probe-") as directory:
        with closing(sqlite3.connect(Path(directory) / "synthetic.db")) as conn:
            run(conn)
