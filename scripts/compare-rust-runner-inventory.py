#!/usr/bin/env python3
"""Compare Cargo libtest binaries with nextest's list for the runner transition."""

import difflib
import json
from pathlib import Path
import subprocess
import sys


def list_tests(binary, directory, *extra):
    output = subprocess.check_output(
        [binary, "--list", "--format", "terse", *extra], cwd=directory, text=True, timeout=30
    )
    return {line.removesuffix(": test") for line in output.splitlines() if line.endswith(": test")}


def cargo_inventory(metadata, artifacts):
    members = set(metadata["workspace_members"])
    directories = {p["id"]: Path(p["manifest_path"]).parent for p in metadata["packages"]}
    suites = {}
    for artifact in artifacts:
        if (
            artifact["reason"] != "compiler-artifact"
            or artifact["package_id"] not in members
            or not artifact["profile"]["test"]
            or not artifact["executable"]
        ):
            continue
        package = artifact["package_id"]
        target = artifact["target"]
        key = (package, target["kind"][0], target["name"])
        if key in suites:
            raise ValueError(f"duplicate Cargo test target {key}")
        binary = artifact["executable"]
        names = list_tests(binary, directories[package])
        ignored = list_tests(binary, directories[package], "--ignored")
        if not ignored <= names:
            raise ValueError(f"ignored tests absent from the complete list for {key}")
        suites[key] = {name: name in ignored for name in names}
    return suites


def nextest_inventory(report):
    suites = {}
    for suite in report["rust-suites"].values():
        key = (suite["package-id"], suite["kind"], suite["binary-name"])
        if key in suites:
            raise ValueError(f"duplicate nextest test target {key}")
        suites[key] = {name: test["ignored"] for name, test in suite["testcases"].items()}
    return suites


def write_inventory(path, suites):
    lines = []
    for key, tests in sorted(suites.items()):
        # Keep a suite row even when the binary has no test functions.
        lines.append("\t".join(("suite", *key)))
        for name, ignored in sorted(tests.items()):
            lines.append("\t".join(("test", *key, name, "ignored" if ignored else "run")))
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return lines


metadata_path, artifacts_path, nextest_path, output_dir = map(Path, sys.argv[1:])
metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
artifacts = map(json.loads, artifacts_path.read_text(encoding="utf-8").splitlines())
cargo = cargo_inventory(metadata, artifacts)
nextest = nextest_inventory(json.loads(nextest_path.read_text(encoding="utf-8")))
cargo_rows = write_inventory(output_dir / "rust-parity-cargo.tsv", cargo)
nextest_rows = write_inventory(output_dir / "rust-parity-nextest.tsv", nextest)
if cargo_rows != nextest_rows:
    delta = difflib.unified_diff(cargo_rows, nextest_rows, fromfile="Cargo", tofile="nextest", lineterm="")
    for line in delta:
        print(line)
    sys.exit("Cargo and nextest test inventories differ")
if not cargo:
    sys.exit("Cargo and nextest both discovered zero targets")
print(
    f"Cargo and nextest inventory match: {len(cargo)} targets, "
    f"{sum(len(tests) for tests in cargo.values())} tests, "
    f"{sum(sum(tests.values()) for tests in cargo.values())} ignored."
)
