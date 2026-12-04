"""Regression tests for the runner parity checker; no Rust toolchain needed."""

import json
import tempfile
import unittest
from pathlib import Path

from check_nextest_shards import verify_shards
from compare_regression_runners import (
    cargo_outcomes,
    expected_outcomes,
    junit_outcomes,
    nextest_inventory,
    require_equal,
)


class RunnerParityTests(unittest.TestCase):
    def test_binary_qualified_identities_and_ignored_cases(self):
        inventory, identifiers = nextest_inventory(json.dumps({
            "rust-suites": {
                "realworld": {
                    "kind": "lib", "binary-name": "realworld", "status": "listed",
                    "testcases": {"same": {"ignored": False}},
                },
                "realworld::cli": {
                    "kind": "test", "binary-name": "cli", "status": "listed",
                    "testcases": {"same": {"ignored": True}},
                },
            },
        }))
        expected = expected_outcomes(inventory)
        log = (
            "Running unittests src/lib.rs (target/debug/deps/realworld-a)\n"
            "test same ... ok\n"
            "Running tests/cli.rs (target/debug/deps/cli-b)\n"
            "test same ... ignored, needs operator material\n"
        )
        paths = {"realworld-a": ("lib", "realworld"), "cli-b": ("test", "cli")}
        require_equal(expected, cargo_outcomes(log, paths), "cargo")
        with tempfile.TemporaryDirectory() as root:
            report = Path(root) / "junit.xml"
            report.write_text(
                '<testsuites><testsuite name="realworld">'
                '<testcase name="same"/></testsuite>'
                '<testsuite name="realworld::cli">'
                '<testcase name="same"><skipped/></testcase>'
                '</testsuite></testsuites>',
                encoding="utf-8",
            )
            require_equal(expected, junit_outcomes(report, identifiers), "nextest")

    def test_missing_or_changed_outcome_fails_closed(self):
        key = (("lib", "realworld"), "case")
        with self.assertRaisesRegex(RuntimeError, "missing="):
            require_equal({key: "ok"}, {}, "missing outcome")
        with self.assertRaisesRegex(RuntimeError, "different="):
            require_equal({key: "ok"}, {key: "ignored"}, "changed disposition")

    def test_duplicate_cargo_outcome_is_rejected(self):
        paths = {"realworld-a": ("lib", "realworld")}
        log = (
            "Running unittests src/lib.rs (realworld-a)\n"
            "test same ... ok\n"
            "test same ... ok\n"
        )
        with self.assertRaisesRegex(RuntimeError, "duplicate Cargo outcome"):
            cargo_outcomes(log, paths)


    def test_shard_union_rejects_duplicate_or_missing_execution(self):
        with tempfile.TemporaryDirectory() as root:
            inventory = Path(root) / "inventory.json"
            inventory.write_text(json.dumps({
                "rust-suites": {
                    "realworld": {
                        "kind": "lib", "binary-name": "realworld", "status": "listed",
                        "testcases": {
                            "a": {"ignored": False},
                            "b": {"ignored": False},
                            "c": {"ignored": False},
                            "live": {"ignored": True},
                        },
                    },
                },
            }), encoding="utf-8")
            first = Path(root) / "first.xml"
            second = Path(root) / "second.xml"

            def report(path, *cases):
                passed = "".join(f'<testcase name="{case}"/>' for case in cases)
                path.write_text(
                    '<testsuites><testsuite name="realworld">' + passed
                    + '<testcase name="live"><skipped/></testcase></testsuite></testsuites>',
                    encoding="utf-8",
                )

            report(first, "a")
            report(second, "b", "c")
            verify_shards(inventory, [first, second])

            report(second, "a", "b", "c")
            with self.assertRaisesRegex(RuntimeError, "duplicate shard execution"):
                verify_shards(inventory, [first, second])
            report(second, "b")
            with self.assertRaisesRegex(RuntimeError, "missing="):
                verify_shards(inventory, [first, second])
            with self.assertRaises(FileNotFoundError):
                verify_shards(inventory, [first, Path(root) / "absent.xml"])


if __name__ == "__main__":
    unittest.main()
