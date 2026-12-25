"""Contract tests for the unfiltered Rust dependency audit."""

import io
import json
from pathlib import Path
import runpy
import subprocess
import unittest
from unittest.mock import patch

policy = runpy.run_path(str(Path(__file__).with_name("check-rust-audit.py")))
findings = policy["findings"]
audit = policy["audit"]


def report():
    return {
        "settings": {
            "target_arch": [],
            "target_os": [],
            "severity": None,
            "ignore": [],
            "informational_warnings": ["unmaintained", "unsound", "notice"],
        },
        "database": {"advisory-count": 1000, "last-commit": "same revision", "last-updated": None},
        "lockfile": {"dependency-count": 10},
        "vulnerabilities": {"found": False, "count": 0, "list": []},
        "warnings": {},
    }


class AuditPolicyTest(unittest.TestCase):
    def test_filters_and_incomplete_result_are_rejected(self):
        for key, value in {
            "ignore": ["RUSTSEC-2026-0620"],
            "target_arch": ["x86_64"],
            "target_os": ["linux"],
            "severity": "high",
            "informational_warnings": [],
            "unexpected": True,
        }.items():
            with self.subTest(key=key):
                data = report()
                data["settings"][key] = value
                with self.assertRaisesRegex(ValueError, "filters"):
                    findings(data)

        data = report()
        data["vulnerabilities"]["count"] = 2
        with self.assertRaisesRegex(ValueError, "incomplete"):
            findings(data)

    def test_native_status_and_single_unfiltered_scan(self):
        clean = report()
        clean["warnings"] = {"unmaintained": [{}]}
        vulnerable = report()
        vulnerable["vulnerabilities"] = {"found": True, "count": 1, "list": [{}]}
        for status, data in ((0, clean), (1, clean), (1, vulnerable), (2, vulnerable)):
            with self.subTest(status=status, vulnerable=data is vulnerable):
                result = subprocess.CompletedProcess("cargo audit", status, json.dumps(data).encode())
                with (
                    patch.object(Path, "read_bytes", return_value=b"same lock data"),
                    patch("sys.stdout", io.TextIOWrapper(io.BytesIO())),
                    patch("sys.stderr", io.StringIO()),
                    patch("subprocess.run", return_value=result) as scan,
                ):
                    self.assertEqual(audit(), status)
                    scan.assert_called_once()
                    self.assertEqual(scan.call_args.args[0][-2:], ["--file", "-"])
                    self.assertEqual(scan.call_args.kwargs["input"], b"same lock data")

    def test_unreliable_scanner_success_is_rejected(self):
        vulnerable = report()
        vulnerable["vulnerabilities"] = {"found": True, "count": 1, "list": [{}]}
        for output, error in (
            (b"invalid JSON", json.JSONDecodeError),
            (json.dumps(vulnerable).encode(), ValueError),
        ):
            with self.subTest(error=error):
                with (
                    patch.object(Path, "read_bytes", return_value=b"same lock data"),
                    patch("sys.stdout", io.TextIOWrapper(io.BytesIO())),
                    patch("subprocess.run", return_value=subprocess.CompletedProcess("cargo audit", 0, output)),
                    self.assertRaises(error),
                ):
                    audit()


if __name__ == "__main__":
    unittest.main()
