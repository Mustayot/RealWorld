import pathlib
import subprocess
import sys
import tempfile
import unittest


SCRIPT = pathlib.Path(__file__).with_name("check_publication.py").resolve()


class PublicationCheck(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.git("init", "-q")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "--allow-empty", "-qm", "Initial fixture")
        self.base = self.git("rev-parse", "HEAD").stdout.strip()
        self.rules = self.root / "private.txt"
        self.rules.write_text("example-internal-model\n", encoding="utf-8-sig")

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, capture_output=True,
                              check=True, text=True)

    def check(self, *args):
        return subprocess.run([sys.executable, str(SCRIPT), "--base", self.base,
                               "--private-denylist", str(self.rules), *args],
                              cwd=self.repo, capture_output=True, text=True)

    def test_added_content_is_checked_without_echoing_the_match(self):
        (self.repo / "notes.md").write_text("Example-internal-model\n", encoding="utf-8")
        self.git("add", "notes.md")
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("private denylist", result.stderr)
        self.assertNotIn("example-internal-model", result.stderr.lower())

    def test_credential_detection_covers_untracked_publication_material(self):
        metadata = self.root / "description.txt"
        metadata.write_text("ghp" + "_" + "x" * 32, encoding="utf-8")
        result = self.check("--publication", str(metadata))
        self.assertEqual(result.returncode, 1)
        self.assertIn("credential pattern", result.stderr)

    def test_unchanged_historical_text_is_not_a_new_disclosure(self):
        (self.repo / "history.md").write_text("example-internal-model\n", encoding="utf-8")
        self.git("add", "history.md")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "-qm", "Preserve fixture provenance")
        self.base = self.git("rev-parse", "HEAD").stdout.strip()
        self.assertEqual(self.check().returncode, 0)

    def test_rejected_commit_is_found_even_after_its_content_is_removed(self):
        note = self.repo / "notes.md"
        note.write_text("example-internal-model\n", encoding="utf-8")
        self.git("add", "notes.md")
        author = ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid")
        self.git(*author, "commit", "-qm", "Add fixture notes")
        self.git("rm", "notes.md")
        self.git(*author, "commit", "-qm", "Remove fixture notes")
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("outgoing commit changes", result.stderr)

    def test_rejected_staged_content_is_found_behind_a_safe_worktree_edit(self):
        note = self.repo / "notes.md"
        note.write_text("example-internal-model\n", encoding="utf-8")
        self.git("add", "notes.md")
        note.write_text("Public text\n", encoding="utf-8")
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("staged changes", result.stderr)

    def test_commit_binary_material_is_checked(self):
        attachment = self.repo / "attachment.bin"
        attachment.write_bytes(b"\x00example-internal-model")
        self.git("add", "attachment.bin")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "-qm", "Add an attachment")
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("outgoing commit changes binary", result.stderr)

    def test_denylist_must_stay_outside_the_checkout(self):
        path = self.repo / self.rules.name
        self.rules.replace(path)
        self.rules = path
        self.assertEqual(self.check().returncode, 2)
