"""Local transport and durability probe. Synthetic only, no production MCP or network."""

import json
import sqlite3
import subprocess
import sys
from contextlib import closing
from math import ceil
from pathlib import Path
from tempfile import TemporaryDirectory
from time import perf_counter_ns

WARMUP = 100
SAMPLES = 1000
REQUEST = {"id": 1, "operation": "get_summary", "resource": "sample", "limit": 1}
RESPONSE = {"id": 1, "result": {"state": "ok", "value": "x" * 1024}}


class Probe:
    def __init__(self, db, mode):
        self.db = db
        self.mode = mode
        self.count = 0
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA synchronous=FULL")
        db.execute(
            "CREATE TABLE events (seq INTEGER PRIMARY KEY, summary TEXT NOT NULL)"
        )
        db.commit()

    def execute(self, data):
        if data != REQUEST:
            raise ValueError("unexpected request")
        self.count += 1
        if self.mode:
            record = json.dumps(
                {
                    "source": "local",
                    "action": data["operation"],
                    "object": data["resource"],
                    "request": self.count,
                }
            )
            self.db.execute("INSERT INTO events(summary) VALUES(?)", (record,))
            if self.count % self.mode == 0:
                self.db.commit()
        return RESPONSE

    def finish(self):
        self.db.commit()
        count = self.db.execute("SELECT count(*) FROM events").fetchone()[0]
        if self.mode and count != SAMPLES + WARMUP:
            raise RuntimeError("audit mismatch")


def serve(path, mode):
    with closing(sqlite3.connect(path)) as db:
        handler = Probe(db, mode)
        for line in sys.stdin.buffer:
            print(json.dumps(handler.execute(json.loads(line))), flush=True)
        handler.finish()


def measure(call):
    times = []
    for i in range(WARMUP + SAMPLES):
        start = perf_counter_ns()
        reply = call(REQUEST)
        elapsed = perf_counter_ns() - start
        if reply != RESPONSE:
            raise RuntimeError("bad response")
        if i >= WARMUP:
            times.append(elapsed / 1e6)
    times.sort()
    return [round(times[ceil(p * SAMPLES) - 1], 5) for p in (0.5, 0.95, 0.99)]


def ipc(path, mode):
    with subprocess.Popen(
        [sys.executable, __file__, str(path), str(mode)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    ) as child:

        def send(data):
            child.stdin.write(json.dumps(data).encode("ascii") + b"\n")
            child.stdin.flush()
            return json.loads(child.stdout.readline())

        try:
            result = measure(send)
        finally:
            child.stdin.close()
        if child.wait(timeout=15) != 0:
            raise RuntimeError("worker failed")
        return result


def run():
    print(
        "Python",
        sys.version.split()[0],
        "SQLite",
        sqlite3.sqlite_version,
        "bytes",
        len(json.dumps(RESPONSE)),
    )
    with TemporaryDirectory(
        prefix="probe-", dir=Path(__file__).resolve().parent
    ) as tmp:
        for i in range(3):
            for mode, bridge in [
                (0, False),
                (1, False),
                (0, True),
                (1, True),
                (32, True),
            ]:
                path = Path(tmp) / f"{i}-{mode}-{bridge}.db"
                if bridge:
                    result = ipc(path, mode)
                else:
                    with closing(sqlite3.connect(path)) as db:
                        handler = Probe(db, mode)
                        result = measure(handler.execute)
                        handler.finish()
                print(i, mode, bridge, *result, flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 3:
        serve(sys.argv[1], int(sys.argv[2]))
    else:
        run()
