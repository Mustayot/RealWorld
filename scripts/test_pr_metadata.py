"""Regression tests for pull request metadata checks."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from check_pr_metadata import check_metadata


TITLE = "fix(product): preserve player-visible state"
BODY = "# Pull Request\n\n## Summary\n\nExplain the change.\n\n## Validation\n\n- NOT_RUN: CI pending.\n"


class PullRequestMetadataTests(unittest.TestCase):
    def test_valid_metadata(self):
        self.assertEqual(check_metadata(TITLE, BODY), [])
        self.assertEqual(check_metadata("feat(api)!: change request contract", BODY), [])
        self.assertEqual(check_metadata(TITLE, BODY + "\n## Compatibility\n\nNo changes.\n"), [])

    def test_nonconforming_titles(self):
        for title in (
            "Qualify provider-neutral product transport",
            "Superseded Issue #3 change set",
            "fix: update",
            "Revert \"some change\"",
            "fix: \u4fee\u590d",
            "fix: valid\nci: second subject",
            "",
        ):
            with self.subTest(title=title):
                self.assertTrue(check_metadata(title, BODY))

    def test_missing_or_empty_sections(self):
        for body in (
            "",
            "Refs #3.\n\nVerification passed.",
            "## Summary\n\nExplain.\n",
            "## Summary\n\n<!-- template -->\n\n## Validation\n\n<!-- pending -->\n",
            "## Summary\n\n### Detail\n\n## Validation\n\nCheck.",
            "## Summary\n\n- <!-- hidden -->\n\n## Validation\n\nCheck.",
            "## Summary\n\nExplain.\n\n## Validation\n\n",
        ):
            with self.subTest(body=body):
                self.assertTrue(check_metadata(TITLE, body))

    def test_fake_nested_duplicate_and_reversed_headings(self):
        for body in (
            "~~~markdown\n## Summary\nText\n## Validation\nText\n~~~",
            "<!--\n## Summary\nText\n## Validation\nText\n-->",
            "> ## Summary\n> Text\n> ## Validation\n> Text",
            BODY + "\n## Summary\n\nDuplicate.",
            "## Validation\n\nCheck.\n\n## Summary\n\nExplain.",
        ):
            with self.subTest(body=body):
                self.assertTrue(check_metadata(TITLE, body))

    def test_nested_content_and_code_are_valid(self):
        body = "## Summary\n\n### Details\n\n- Change behavior.\n\n## Validation\n\n~~~sh\npython -m unittest\n~~~\n"
        self.assertEqual(check_metadata(TITLE, body), [])

    def test_cli_event_dispositions(self):
        script = Path(__file__).with_name("check_pr_metadata.py")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "event.json"
            for payload, expected in (
                ({"pull_request": {"title": TITLE, "body": BODY}}, 0),
                ({"pull_request": {"title": TITLE, "body": None}}, 1),
                ({"pull_request": {"title": "bad title", "body": BODY}}, 1),
                ({"pull_request": {"title": 1, "body": BODY}}, 2),
                ({}, 2),
            ):
                with self.subTest(payload=payload):
                    path.write_text(json.dumps(payload), encoding="utf-8")
                    result = subprocess.run(
                        [sys.executable, str(script), str(path)],
                        capture_output=True, text=True, check=False,
                    )
                    self.assertEqual(result.returncode, expected, result.stderr)
            path.write_text("not json", encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(script), str(path)],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
