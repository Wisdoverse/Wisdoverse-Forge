#!/usr/bin/env python3
"""Report test results from libtest output or nextest JUnit and inventory files."""

import json
import os
import re
import sys
import xml.etree.ElementTree as ET


def report(row):
    if output := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(output, "a", encoding="utf-8") as summary:
            print(row, file=summary)
    print(row)


name = sys.argv[1]
if len(sys.argv) > 2 and sys.argv[2] == "--nextest":
    with open(sys.argv[3], encoding="utf-8") as inventory:
        tests = [
            test for suite in json.load(inventory)["rust-suites"].values()
            for test in suite["testcases"].values()
        ]
    ignored = sum(test["ignored"] for test in tests)
    selected = len(tests) - ignored
    cases = ET.parse(sys.argv[4]).iter("testcase")
    completed = [case for case in cases if case.find("skipped") is None]
    failed = sum(case.find("failure") is not None or case.find("error") is not None for case in completed)
    passed = len(completed) - failed
    not_run = max(0, selected - len(completed))
    report(f"- {name} — {passed} passed, {failed} failed, {ignored} ignored, {not_run} not run.")
    if not passed or failed or len(completed) != selected:
        sys.exit(f"{name} expected all {selected} selected tests to pass")
else:
    passed = failed = ignored = 0
    found_result = False
    for line in sys.stdin:
        sys.stdout.write(line)
        count = re.match(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", line)
        if count:
            found_result = True
            passed += int(count[1])
            failed += int(count[2])
            ignored += int(count[3])

    if not found_result:
        sys.exit(f"{name} produced no libtest result records")
    report(f"- {name} — {passed} passed, {failed} failed, {ignored} ignored.")
    minimum = int(sys.argv[2]) if len(sys.argv) > 2 else 1
    if passed < minimum or failed:
        sys.exit(f"{name} expected at least {minimum} passing tests and zero failures")
