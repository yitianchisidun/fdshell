"""Run the offline UI checks and regenerate the review screenshots."""

import subprocess
import sys
from pathlib import Path


def main():
    tests = Path(__file__).resolve().parent / "ui_tests"
    subprocess.run([sys.executable, str(tests.parent / "sync_design.py"), "--check"], check=True)
    for suite in (
        "design",
        "validate",
        "flows",
        "fulltest",
        "test_drag",
        "test_extras",
        "security",
    ):
        subprocess.run(
            [sys.executable, "-X", "utf8", str(tests / (suite + ".py"))], check=True
        )


if __name__ == "__main__":
    main()
