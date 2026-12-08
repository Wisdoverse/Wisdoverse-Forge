"""Contract tests for the one temporary RustSec exception."""

from copy import deepcopy
from datetime import date
import io
import json
from pathlib import Path
import runpy
import subprocess
import unittest
from unittest.mock import Mock, patch

policy = runpy.run_path(str(Path(__file__).with_name("check-rust-audit.py")))
findings = policy["findings"]
check_exception = policy["check_exception"]
check_cfg = policy["check_cfg"]
audit = policy["audit"]
EXPIRES = policy["EXPIRES"]
ADVISORY = policy["ADVISORY"]


def report():
    return {
        "settings": {"target_arch": [], "target_os": [], "severity": None, "ignore": [],
            "informational_warnings": ["unmaintained", "unsound", "notice"],},
        "database": {"advisory-count": 1000, "last-commit": "same revision", "last-updated": None},
        "lockfile": {"dependency-count": 10},
        "vulnerabilities": {
            "found": True,
            "count": 1,
            "list": [{
                "advisory": {"id": ADVISORY, "package": policy["PACKAGE"]},
                "package": {
                    "name": policy["PACKAGE"],
                    "version": policy["VERSION"],
                    "source": policy["REGISTRY"],
                    "checksum": policy["CHECKSUM"],
                },
            }],
        },
        "warnings": {},
    }


class AuditPolicyTest(unittest.TestCase):
    def test_expiry_boundary_and_exact_package(self):
        data = report()
        entries = findings(data, [])
        check_exception(data, entries, date(2026, 12, 15))
        with self.assertRaisesRegex(ValueError, "expired"):
            check_exception(data, entries, EXPIRES)
        for key, value in {
            "version": "5.0.0", "checksum": "different", "source": "git+example",
            "name": "another-package", "replace": "replacement",
        }.items():
            with self.subTest(key=key):
                altered = deepcopy(entries)
                altered[0]["package"][key] = value
                with self.assertRaisesRegex(ValueError, "outside"):
                    check_exception(data, altered, date(2026, 12, 15))
        with self.assertRaisesRegex(ValueError, "exactly one"):
            check_exception(data, entries * 2, date(2026, 12, 15))

    def test_filters_and_incomplete_result_are_rejected(self):
        for key, value in {
            "ignore": [ADVISORY], "target_arch": ["x86_64"], "severity": "high", "unexpected": True,
        }.items():
            with self.subTest(key=key):
                data = report()
                data["settings"][key] = value
                with self.assertRaisesRegex(ValueError, "filters"):
                    findings(data, [])
        data = report()
        data["vulnerabilities"]["count"] = 2
        with self.assertRaisesRegex(ValueError, "incomplete"):
            findings(data, [])

    def test_unknown_warning_cannot_hide_behind_exception(self):
        data = report()
        data["warnings"] = {
            "unmaintained": [{
                "advisory": {"id": "unrecognized"},
                "package": {"name": "new", "version": "1.0", "source": policy["REGISTRY"]},
            }],
        }
        with self.assertRaisesRegex(ValueError, "unrecognized"):
            check_exception(data, findings(data, []), date(2026, 12, 15))

    def test_requires_effective_stable_linux_x86_64_cfg(self):
        version = f"release: 1.100.1\nhost: {policy['TARGET']}\n"
        cfg = "\n".join(f'{key}="{value}"' for key, value in policy["EXPECTED_CFG"].items())
        check_cfg(version, cfg, {})
        for release in ("1.100.1-nightly", "1.100.1-beta.1", "1.100.1-dev"):
            with self.subTest(release=release), self.assertRaises(ValueError):
                check_cfg(version.replace("1.100.1", release), cfg, {})
        for altered in (
            cfg + "\nnightly", cfg.replace('target_arch="x86_64"', 'target_arch="aarch64"'),
            cfg.replace('target_env="gnu"', 'target_env="musl"'), cfg.replace('"simd"', '"avx512"'),
            cfg + '\ncurve25519_dalek_backend="serial"',
        ):
            with self.subTest(cfg=altered), self.assertRaises(ValueError):
                check_cfg(version, altered, {})
        for key in policy["COMPILER_OVERRIDES"]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                check_cfg(version, cfg, {key: "override"})

    def test_compiler_identity_comes_from_the_cargo_probe(self):
        compiler = policy["build_compiler"]
        log = "   Running `/stable/bin/rustc --crate-name curve25519_dalek --print=cfg`"
        self.assertEqual(compiler(log), "/stable/bin/rustc")
        for altered in ("", log + "\n" + log, log.replace("`/stable", "`sccache /stable")):
            with self.subTest(log=altered), self.assertRaises(ValueError):
                compiler(altered)

    def test_native_status_and_unchanged_inputs(self):
        original = report()
        original["warnings"] = {
            "yanked": [{
                "advisory": None,
                "package": {"name": "sha2", "version": "0.11.2", "source": policy["REGISTRY"]},
            }],
        }
        remaining = deepcopy(original)
        remaining["settings"]["ignore"] = [ADVISORY]
        remaining["vulnerabilities"] = {"found": False, "count": 0, "list": []}

        def result(status, data):
            return subprocess.CompletedProcess("cargo audit", status, json.dumps(data).encode())

        clean = deepcopy(remaining)
        clean["settings"]["ignore"] = []
        for before, data, after, expected, scans in (
            (0, clean, 0, 0, 1),
            (1, clean, 0, 1, 1),
            (1, original, 0, 0, 2),
            (1, original, 1, 1, 2),
            (1, original, 2, 2, 2),
            (2, original, 0, 2, 1),
        ):
            with self.subTest(before=before, after=after, scans=scans):
                with (
                    patch.dict(audit.__globals__, {"datetime": FakeClock}),
                    patch.object(Path, "read_bytes", return_value=b"same lock data"),
                    patch("sys.stdout", io.TextIOWrapper(io.BytesIO())),
                    patch.dict(audit.__globals__, {
                        "scan": Mock(side_effect=[result(before, data), result(after, remaining)]),
                        "build_evidence": Mock(return_value="release: 1.100.1"),
                        "db_revision": Mock(return_value="same revision"),
                    }),
                ):
                    self.assertEqual(audit(), expected)
                    self.assertEqual(audit.__globals__["scan"].call_count, scans)


class FakeClock:
    @staticmethod
    def now(_zone):
        return FakeClock()

    def date(self):
        return date(2026, 12, 15)


if __name__ == "__main__":
    unittest.main()
