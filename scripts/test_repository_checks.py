"""Positive and negative regression cases for the repository checker."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from check_repository import check_docs, valid_subject


class RepositoryChecks(unittest.TestCase):
    def test_documents(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "guide").mkdir()
            (root / "guide/中文 File.md").write_text("# Guide\n\n## Same\n\n## Same\n\n## Same-1\n", encoding="utf-8", newline="\n")
            (root / "README.md").write_text('<h1>Declaration</h1>\n<a href="guide/中文%20File.md#same-2">Link</a>\n', encoding="utf-8", newline="\n")
            # Same-1 is an explicit suffixed title; the duplicate owns same-1,
            # so GitHub-style collision handling assigns same-1-1 to that title.
            (root / "README.md").write_text('<h1>Declaration</h1>\n<a href="guide/中文%20File.md#same-1-1">Link</a>\n', encoding="utf-8", newline="\n")
            tracked = {"README.md", "guide/中文 File.md"}
            errors, count, _ = check_docs(root, tracked)
            self.assertEqual((errors, count), ([], 2))
            (root / "README.md").write_text('[bad](guide/missing.md)\n[bad](guide/中文%20File.md#absent)\n[bad](guide/中文%20file.md)\n', encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, tracked)
            self.assertEqual(len(errors), 3)
            self.assertTrue(any("missing anchor" in error for error in errors))
            (root / "guide/中文 File.md").write_bytes(b"# Guide\r\n\r\n### Jump\r\n\r\n```\r\ncode")
            errors, _, _ = check_docs(root, tracked)
            self.assertTrue(any("non-LF" in error for error in errors))
            self.assertTrue(any("skipped heading" in error for error in errors))
            self.assertTrue(any("requires a language" in error for error in errors))
            self.assertTrue(any("unclosed code fence" in error for error in errors))

    def test_commit_subjects(self):
        for subject in ("docs: clarify the build matrix", "feat(api)!: change the contract", 'Revert "old change"'):
            self.assertTrue(valid_subject(subject), subject)
        for subject in ("update", "fix: fix again", "feat: ", "fixup! docs: clarify the build matrix", "unknown: add a file"):
            self.assertFalse(valid_subject(subject), subject)

    def test_cli_exit_status(self):
        script = Path(__file__).with_name("check_repository.py").resolve()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            path = root / "README.md"
            path.write_text("# Valid\n", encoding="utf-8", newline="\n")
            subprocess.run(["git", "-C", str(root), "add", "README.md"], check=True)
            command = [sys.executable, str(script), "--root", str(root)]
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
            path.write_text("# Invalid\n\n[broken](absent.md)\n", encoding="utf-8", newline="\n")
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 1)
            self.assertEqual(subprocess.run(command + ["--base", "invalid-ref"], capture_output=True).returncode, 2)


if __name__ == "__main__":
    unittest.main()
