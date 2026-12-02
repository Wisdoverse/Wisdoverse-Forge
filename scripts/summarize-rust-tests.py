#!/usr/bin/env python3
"""Stream libtest output and record how many tests each CI invocation ran."""

import os
import re
import sys

passed = failed = ignored = 0
for line in sys.stdin:
    sys.stdout.write(line)
    count = re.match(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", line)
    if count:
        passed += int(count[1])
        failed += int(count[2])
        ignored += int(count[3])

row = f"- {sys.argv[1]} — {passed} passed, {failed} failed, {ignored} ignored."
if output := os.environ.get("GITHUB_STEP_SUMMARY"):
    with open(output, "a", encoding="utf-8") as summary:
        print(row, file=summary)
print(row)
minimum = int(sys.argv[2]) if len(sys.argv) > 2 else 1
if passed < minimum or failed:
    sys.exit(f"{sys.argv[1]} expected at least {minimum} passing tests and zero failures")
