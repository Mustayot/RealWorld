"""Guard the event-routing contract of the two required CI workflows."""

import re
import unittest
from pathlib import Path


WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"


def section(source, name):
    # These workflows use block-style top-level mappings. Actionlint is
    # responsible for YAML syntax; this checks the intended routing contract.
    match = re.search(rf"(?m)^{re.escape(name)}:\n((?:[ \t]+[^\n]*\n|\n)*)", source)
    if match is None:
        raise AssertionError(f"missing workflow section: {name}")
    return match[1]


def pull_request_events(source):
    events = section(source, "on")
    match = re.search(r"(?m)^  pull_request:\n    branches: \[main\]\n    types: \[([^\n]+)\]$", events)
    if match is None:
        raise AssertionError("expected explicit main PR event types")
    return set(part.strip() for part in match[1].split(","))


class WorkflowRoutingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.quality = (WORKFLOWS / "quality.yml").read_text(encoding="utf-8")
        cls.metadata = (WORKFLOWS / "pr-metadata.yml").read_text(encoding="utf-8")

    def test_pr_event_routing(self):
        quality_events = pull_request_events(self.quality)
        metadata_events = pull_request_events(self.metadata)
        self.assertEqual(quality_events, {"opened", "synchronize", "reopened"})
        self.assertEqual(metadata_events, quality_events | {"edited"})
        for event in ("ready_for_review", "converted_to_draft"):
            with self.subTest(event=event):
                self.assertNotIn(event, quality_events | metadata_events)

    def test_non_pr_event_routing(self):
        self.assertRegex(section(self.quality, "on"), r"(?m)^  push:\n    branches: \[main\]$")
        self.assertRegex(section(self.quality, "on"), r"(?m)^  workflow_dispatch:$")
        self.assertEqual(
            re.findall(r"(?m)^  ([a-z_]+):", section(self.metadata, "on")),
            ["pull_request"],
        )

    def test_concurrency_is_independent(self):
        quality = section(self.quality, "concurrency")
        metadata = section(self.metadata, "concurrency")
        self.assertIn("group: quality-${{ github.event_name }}-${{ github.ref }}", quality)
        self.assertIn("group: pr-metadata-${{ github.event.pull_request.number }}", metadata)
        for config in (quality, metadata):
            self.assertIn("cancel-in-progress: true", config)

    def test_required_check_names_and_scope(self):
        self.assertNotIn("scripts/check_pr_metadata.py", self.quality)
        self.assertIn("name: Quality gate", self.quality)
        self.assertIn("needs: [documentation, rust, release, dependency-audit, coverage]", self.quality)
        metadata_jobs = section(self.metadata, "jobs")
        self.assertEqual(re.findall(r"(?m)^  ([\w-]+):", metadata_jobs), ["metadata"])
        self.assertIn("name: PR metadata", metadata_jobs)
        self.assertNotRegex(metadata_jobs, r"(?m)^    if:")
        self.assertIn('python scripts/check_pr_metadata.py "$RUNNER_TEMP/pr-metadata.json"', metadata_jobs)
        self.assertNotRegex(metadata_jobs, r"(?m)^\s*continue-on-error:")

    def test_metadata_uses_current_data_and_read_only_permissions(self):
        permissions = section(self.metadata, "permissions")
        self.assertEqual(
            set(permissions.split()), {"contents:", "read", "pull-requests:"}
        )
        self.assertIn('gh api "repos/$GITHUB_REPOSITORY/pulls/$PR_NUMBER"', self.metadata)
        self.assertIn("persist-credentials: false", self.metadata)
        self.assertNotIn("pull_request_target:", self.metadata)
        self.assertNotIn("github.event.pull_request.title", self.metadata)
        self.assertNotIn("github.event.pull_request.body", self.metadata)


if __name__ == "__main__":
    unittest.main()
