"""Run cargo-audit with one temporary, build-qualified advisory exception."""

from datetime import date, datetime, timezone
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

ADVISORY = "RUSTSEC-2026-0620"
PACKAGE = "curve25519-dalek"
VERSION = "4.1.3"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
CHECKSUM = "97fb8b7c4503de7d6ae7b42ab72a5a59857b4c937ec27a3d4539dba95b5ab2be"
EXPIRES = date(2026, 12, 16)

# Already reported by cargo-audit under the normal warning policy. The second
# scan still applies the auditor's exit policy, including any stricter deny.
KNOWN_WARNINGS = {
    ("unmaintained", "RUSTSEC-2026-0543", "chrono", "0.4.45"),
    ("unmaintained", "RUSTSEC-2026-0542", "humantime", "2.4.0"),
    ("yanked", None, "sha2", "0.11.2"),
}
TARGET = "x86_64-unknown-linux-gnu"
EXPECTED_CFG = {
    "curve25519_dalek_backend": "simd",
    "curve25519_dalek_bits": "64",
    "target_arch": "x86_64",
    "target_os": "linux",
    "target_env": "gnu",
    "target_pointer_width": "64",
}
COMPILER_OVERRIDES = {
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_BOOTSTRAP",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
}


def findings(report, ignore):
    settings = report["settings"]
    if (
        set(settings) - {"ignore", "target_arch", "target_os", "severity", "informational_warnings"}
        or settings["ignore"] != ignore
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


def check_exception(report, entries, today):
    if today >= EXPIRES:
        raise ValueError(f"{ADVISORY} exception expired at {EXPIRES} 00:00 UTC")
    if len(entries) != 1:
        raise ValueError("the exception requires exactly one vulnerability")
    entry = entries[0]
    package = entry["package"]
    if (
        entry["advisory"]["id"] != ADVISORY
        or entry["advisory"]["package"] != PACKAGE
        or (package["name"], package["version"], package["source"], package["checksum"])
        != (PACKAGE, VERSION, REGISTRY, CHECKSUM)
        or package.get("replace") is not None
    ):
        raise ValueError("the vulnerability is outside the package-specific exception")

    seen = set()
    for category, warnings in report["warnings"].items():
        if not isinstance(warnings, list) or not warnings:
            raise ValueError("the scanner warning report is incomplete")
        for warning in warnings:
            package = warning["package"]
            key = (category, (warning["advisory"] or {}).get("id"), package["name"], package["version"])
            if key not in KNOWN_WARNINGS or key in seen or package["source"] != REGISTRY:
                raise ValueError(f"unrecognized scanner warning {key}")
            seen.add(key)


def check_cfg(version, cfg, env):
    if any(env.get(name) for name in COMPILER_OVERRIDES):
        raise ValueError("the exception does not cover overridden compilers or compiler wrappers")
    if not re.search(r"^release: 1\.\d+\.\d+$", version, re.MULTILINE) or (
        f"host: {TARGET}" not in version.splitlines()
    ):
        raise ValueError(f"the exception requires a stable Rust compiler on {TARGET}")
    lines = cfg.splitlines()
    if any(line == "nightly" or line.startswith("nightly=") for line in lines):
        raise ValueError("the affected crate enables its nightly backend")
    for flag, value in EXPECTED_CFG.items():
        matches = [line for line in lines if line == flag or line.startswith(f"{flag}=")]
        if matches != [f'{flag}="{value}"']:
            raise ValueError(f"the affected crate did not report the qualified {flag} setting")


def build_compiler(log):
    compilers = []
    for line in log.splitlines():
        command = line.strip()
        if not command.startswith("Running `") or not command.endswith("`"):
            continue
        args = shlex.split(command.removeprefix("Running `").removesuffix("`"))
        if "--print=cfg" in args and "--crate-name" in args:
            i = args.index("--crate-name")
            if args[i + 1:i + 2] == ["curve25519_dalek"]:
                compilers.append(args[0])
    if len(compilers) != 1 or Path(compilers[0]).name != "rustc":
        raise ValueError("Cargo did not report one direct rustc invocation for the affected crate")
    return compilers[0]


def build_evidence():
    if any(os.environ.get(name) for name in COMPILER_OVERRIDES):
        raise ValueError("the exception does not cover overridden compilers or compiler wrappers")
    probe = subprocess.run(
        [
            "cargo", "rustc", "--locked", "--verbose", "--color", "never", "-p",
            f"{PACKAGE}@{VERSION}", "--lib", "--", "--print=cfg",
        ],
        capture_output=True,
        text=True,
    )
    if probe.returncode:
        print(probe.stderr, file=sys.stderr, end="")
        probe.check_returncode()
    compiler = build_compiler(probe.stderr)
    version = subprocess.check_output([compiler, "-vV"], text=True)
    check_cfg(version, probe.stdout, os.environ)
    return next(line for line in version.splitlines() if line.startswith("release: "))


def scan(db, lock, *options):
    return subprocess.run(
        [
            "cargo", "audit", "--db", str(db), "--url", "https://github.com/RustSec/advisory-db.git",
            "--json", "--file", "-", *options,
        ],
        input=lock,
        stdout=subprocess.PIPE,
    )


def db_revision(db):
    return subprocess.check_output(["git", "-C", str(db), "rev-parse", "HEAD"], text=True).strip()


def audit():
    lockfile = Path("Cargo.lock")
    lock = lockfile.read_bytes()
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    db = cargo_home / "advisory-db"
    original = scan(db, lock)
    sys.stdout.buffer.write(original.stdout)
    sys.stdout.buffer.flush()
    if original.returncode not in (0, 1):
        print(f"cargo-audit could not complete (exit {original.returncode}).", file=sys.stderr)
        return original.returncode
    report = json.loads(original.stdout)
    entries = findings(report, [])
    if not entries:
        if original.returncode:
            print("cargo-audit rejected the remaining diagnostics.", file=sys.stderr)
        return original.returncode
    if original.returncode == 0:
        raise ValueError("the scanner exited successfully despite reported vulnerabilities")

    today = datetime.now(timezone.utc).date()
    check_exception(report, entries, today)
    before_db = db_revision(db)
    if report["database"]["last-commit"] != before_db:
        raise ValueError("the first scan did not confirm the current advisory database revision")
    compiler = build_evidence()
    if lockfile.read_bytes() != lock or db_revision(db) != before_db:
        raise ValueError("the lockfile or advisory database changed during validation")

    # The first scan already matched the only finding to an exact package. A
    # second scan of the same inputs preserves native exit handling for warnings.
    remaining = scan(db, lock, "--no-fetch", "--ignore", ADVISORY)
    if remaining.returncode != 0:
        sys.stdout.buffer.write(remaining.stdout)
        print(f"cargo-audit rejected the remaining diagnostics (exit {remaining.returncode}).", file=sys.stderr)
        return remaining.returncode
    remainder = json.loads(remaining.stdout)
    # cargo-audit reports null Git metadata when fetching was disabled. The
    # actual database revision is verified independently across both scans.
    before_database = report["database"]
    after_database = remainder["database"]
    if (
        findings(remainder, [ADVISORY])
        or remainder["lockfile"] != report["lockfile"]
        or after_database["advisory-count"] != before_database["advisory-count"]
        or after_database["last-commit"] not in (None, before_db)
        or after_database["last-updated"] not in (None, before_database["last-updated"])
        or remainder["warnings"] != report["warnings"]
        or db_revision(db) != before_db
        or lockfile.read_bytes() != lock
        or datetime.now(timezone.utc).date() >= EXPIRES
    ):
        raise ValueError("the two audit results or their inputs disagree")
    print(f"{ADVISORY}: accepted {PACKAGE} {VERSION} for {TARGET}, {compiler}; expires {EXPIRES} UTC.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(audit())
    except (AttributeError, KeyError, OSError, StopIteration, TypeError, ValueError, subprocess.SubprocessError) as error:
        print(f"Rust dependency audit rejected: {error}", file=sys.stderr)
        sys.exit(1)
