#!/usr/bin/env python3
"""Check the nextest result summary through its CLI."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class NextestSummaryTest(unittest.TestCase):
    def test_completed_case_identities(self):
        script = Path(__file__).with_name("summarize-rust-tests.py")
        inventory = {
            "rust-suites": {
                "probe": {"testcases": {"shared": {"ignored": False}, "ignored": {"ignored": True}}},
                "probe::extra": {"testcases": {"shared": {"ignored": False}}},
            },
        }
        workspace_case = '<testcase classname="probe" name="shared"/>'
        extra_case = '<testcase classname="probe::extra" name="shared"/>'
        ignored_case = '<testcase classname="probe" name="ignored"/>'
        skipped_case = '<testcase classname="probe" name="shared"><skipped/></testcase>'
        failure_case = '<testcase classname="probe" name="shared"><failure/><error/></testcase>'
        examples = [
            ("reordered", extra_case + workspace_case, 0, "2 passed, 0 failed, 1 ignored, 0 not run."),
            (
                "substituted", ignored_case + extra_case, 1,
                "2 passed, 0 failed, 1 ignored, 1 not run, 1 unexpected.",
            ),
            (
                "duplicated in place of another binary", extra_case * 2, 1,
                "2 passed, 0 failed, 1 ignored, 1 not run, 1 unexpected.",
            ),
            (
                "extra duplicate", workspace_case + extra_case * 2, 1,
                "3 passed, 0 failed, 1 ignored, 0 not run, 1 unexpected.",
            ),
            ("skipped", skipped_case + extra_case, 1, "1 passed, 0 failed, 1 ignored, 1 not run."),
            ("failed", failure_case + extra_case, 1, "1 passed, 1 failed, 1 ignored, 0 not run."),
        ]
        with tempfile.TemporaryDirectory() as directory:
            inventory_path = Path(directory) / "inventory.json"
            junit_path = Path(directory) / "junit.xml"
            inventory_path.write_text(json.dumps(inventory), encoding="utf-8")
            env = {**os.environ, "GITHUB_STEP_SUMMARY": ""}
            for label, cases, status, counts in examples:
                with self.subTest(label=label):
                    junit_path.write_text(
                        f"<testsuites><testsuite>{cases}</testsuite></testsuites>", encoding="utf-8",
                    )
                    result = subprocess.run(
                        [sys.executable, script, "Workspace", "--nextest", inventory_path, junit_path],
                        capture_output=True, text=True, env=env, check=False,
                    )
                    self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                    self.assertEqual(result.stdout.strip(), f"- Workspace — {counts}")


if __name__ == "__main__":
    unittest.main()
