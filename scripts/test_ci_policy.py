"""Regression tests for CI policy, including negative dispositions."""

import itertools
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from ci_policy import determine_scope, gate_passes, rust_required


def record(path, old="100644", new="100644", status="M"):
    return f":{old} {new} 1234567 7654321 {status}\0{path}\0".encode()


class QualityPolicy(unittest.TestCase):
    def test_documentation_scope(self):
        for path in ("README.md", "docs/development/example.md", "docs/a b.md"):
            with self.subTest(path=path):
                self.assertFalse(rust_required(record(path)))
        for path in (
            "Cargo.lock", "src/lib.rs", "scripts/ci_policy.py",
            ".github/workflows/quality.yml", "tests/fixture.md",
            "fixtures/readme.md", "research/README.md",
            "docs/evidence/README.md", "SOURCE_LINEAGE.md",
            "docs/example.json", "rust-toolchain.toml",
        ):
            with self.subTest(path=path):
                self.assertTrue(rust_required(record(path)))
        self.assertTrue(rust_required(b""))
        self.assertTrue(rust_required(record("README.md") + record("src/lib.rs")))

    def test_mode_and_status_changes(self):
        self.assertTrue(rust_required(record("docs/link.md", new="120000")))
        self.assertTrue(rust_required(record("docs/executable.md", new="100755")))
        self.assertTrue(rust_required(record("docs/new.md", status="T")))
        self.assertFalse(rust_required(record("docs/new.md", old="000000", status="A")))
        self.assertFalse(rust_required(record("docs/old.md", new="000000", status="D")))
        with self.assertRaises(ValueError):
            rust_required(b"malformed\0")
        with self.assertRaises(ValueError):
            rust_required(record("docs/a.md")[:-1])

    def test_manual_scope_is_full(self):
        for base in ("", "0" * 40):
            self.assertTrue(determine_scope(base, "unused"))

    def test_gate_truth_table(self):
        states = ("success", "failure", "cancelled", "skipped", "")
        cases = itertools.product(states, ("true", "false", "", "unknown"), *([states] * 4))
        allowed = {
            ("success", "true", "success", "success", "success", "success"),
            ("success", "false", "skipped", "skipped", "skipped", "skipped"),
        }
        for case in cases:
            with self.subTest(case=case):
                self.assertEqual(gate_passes(*case), case in allowed)

    def test_git_rename_and_invalid_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def git(*args):
                return subprocess.check_output(
                    ["git", "-C", tmp, *args], stderr=subprocess.STDOUT
                ).decode().strip()

            git("init", "-q")
            git("config", "user.email", "test@example.invalid")
            git("config", "user.name", "CI policy test")
            (root / "docs").mkdir()
            (root / "source.rs").write_text("fn main() {}\n", encoding="utf-8")
            git("add", ".")
            git("commit", "-qm", "initial")
            base = git("rev-parse", "HEAD")
            (root / "docs" / "guide.md").write_text("# Test guide\n", encoding="utf-8")
            git("add", "docs/guide.md")
            git("commit", "-qm", "documentation only")
            docs_head = git("rev-parse", "HEAD")
            git("mv", "source.rs", "docs/source.md")
            git("commit", "-qm", "rename")
            head = git("rev-parse", "HEAD")
            original = os.getcwd()
            try:
                os.chdir(tmp)
                self.assertFalse(determine_scope(base, docs_head))
                self.assertTrue(determine_scope(base, head))
                with self.assertRaises(subprocess.CalledProcessError):
                    determine_scope("invalid-base", head)
            finally:
                os.chdir(original)


if __name__ == "__main__":
    unittest.main()
