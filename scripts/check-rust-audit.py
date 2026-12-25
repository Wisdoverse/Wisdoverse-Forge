"""Run cargo-audit and reject filtered or incomplete reports."""

import json
import os
from pathlib import Path
import subprocess
import sys


def findings(report):
    settings = report["settings"]
    if (
        set(settings) - {"ignore", "target_arch", "target_os", "severity", "informational_warnings"}
        or settings["ignore"] != []
        or settings["target_arch"] != []
        or settings["target_os"] != []
        or settings["severity"] is not None
        or settings["informational_warnings"]
        != ["unmaintained", "unsound", "notice"]
    ):
        raise ValueError("the scanner report uses unexpected filters")
    data = report["vulnerabilities"]
    entries = data["list"]
    if (
        not isinstance(entries, list)
        or type(data["count"]) is not int
        or data["count"] != len(entries)
        or data["found"] is not bool(entries)
        or type(report["lockfile"]["dependency-count"]) is not int
        or report["lockfile"]["dependency-count"] <= 0
        or set(report["database"]) != {"advisory-count", "last-commit", "last-updated"}
        or type(report["database"]["advisory-count"]) is not int
        or report["database"]["advisory-count"] <= 0
        or not isinstance(report["warnings"], dict)
    ):
        raise ValueError("the scanner report is incomplete or inconsistent")
    return entries


def audit():
    lock = Path("Cargo.lock").read_bytes()
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    scan = subprocess.run(
        [
            "cargo", "audit", "--db", str(cargo_home / "advisory-db"),
            "--url", "https://github.com/RustSec/advisory-db.git", "--json", "--file", "-",
        ],
        input=lock,
        stdout=subprocess.PIPE,
    )
    sys.stdout.buffer.write(scan.stdout)
    sys.stdout.buffer.flush()
    if scan.returncode not in (0, 1):
        print(f"cargo-audit could not complete (exit {scan.returncode}).", file=sys.stderr)
        return scan.returncode

    entries = findings(json.loads(scan.stdout))
    if entries and scan.returncode == 0:
        raise ValueError("the scanner exited successfully despite reported vulnerabilities")
    if not entries and scan.returncode:
        print("cargo-audit rejected the remaining diagnostics.", file=sys.stderr)
    return scan.returncode


if __name__ == "__main__":
    try:
        sys.exit(audit())
    except (AttributeError, KeyError, OSError, TypeError, ValueError, subprocess.SubprocessError) as error:
        print(f"Rust dependency audit rejected: {error}", file=sys.stderr)
        sys.exit(1)
