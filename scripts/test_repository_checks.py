"""Positive and negative regression cases for the repository checker."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from check_repository import check_docs, check_engineering_paths, valid_subject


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

    def test_project_skill_invocation_policy(self):
        root = Path(__file__).resolve().parents[1] / ".agents" / "skills"
        entry_points = {
            "wayfinder", "improve-codebase-architecture", "codebase-design"
        }
        companions = {"grilling", "domain-modeling", "research", "prototype"}
        installed = {p.parent.name for p in root.glob("*/SKILL.md")}
        self.assertEqual(installed, entry_points | companions)
        for name in sorted(installed):
            with self.subTest(skill=name):
                skill = (root / name / "SKILL.md").read_text(encoding="utf-8")
                metadata = (root / name / "agents" / "openai.yaml").read_text(
                    encoding="utf-8"
                )
                expected = "true" if name in entry_points else "false"
                self.assertEqual(
                    [line.strip() for line in metadata.splitlines()
                     if line.strip().startswith("allow_implicit_invocation:")],
                    [f"allow_implicit_invocation: {expected}"],
                )
                if name in entry_points:
                    frontmatter = skill.split("---", 2)[1]
                    self.assertIn(f"\nname: {name}\n", frontmatter)
                    self.assertNotIn("disable-model-invocation: true", frontmatter)

    def test_imported_skill_style_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            imported = ".agents/skills/grilling/SKILL.md"
            other = ".agents/skills/local/SKILL.md"
            raw = "---\nname: grilling\n---\n\n### Example\n\n```\nexample\n```\n"
            for path in (imported, other):
                target = root / path
                target.parent.mkdir(parents=True)
                target.write_text(raw, encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, {imported})
            self.assertEqual(errors, [])
            errors, _, _ = check_docs(root, {other})
            self.assertTrue(any("heading" in error or "fence" in error for error in errors))
            (root / imported).write_text(
                raw + "\n[missing](absent.md)\n\n\u4e2d\u6587\n",
                encoding="utf-8", newline="\n"
            )
            errors, _, _ = check_docs(root, {imported})
            self.assertTrue(any("missing or case-mismatched target" in error for error in errors))
            self.assertTrue(any("Han characters" in error for error in errors))
            (root / imported).write_bytes(raw.replace("\n", "\r\n").encode())
            errors, _, _ = check_docs(root, {imported})
            self.assertTrue(any("non-LF" in error for error in errors))

    def test_document_language(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "docs/overview").mkdir(parents=True)
            (root / "tests/fixtures").mkdir(parents=True)
            documents = {
                "README.zh-CN.md": "# 中文说明\n",
                "README.md": "# English\n\n[简体中文](README.zh-CN.md)\n",
                "docs/overview/README.md": "# Overview\n\nEnglish glossary (已实现).\n",
                "docs/overview/README.zh-CN.md": "# 技术概述\n",
                "tests/fixtures/original.md": "# 原始夹具\n",
                "docs/中文.md": "# Target\n",
                "docs/html.md": '# Links\n\n<div><a href="中文.md">Guide</a></div>\n',
                "docs/guide.md": "# Guide\n\nExact output: `没有真实 POST`.\n\n```text\n原始输出\n```\n",
            }
            for path, content in documents.items():
                (root / path).write_text(content, encoding="utf-8", newline="\n")
            errors, count, _ = check_docs(root, set(documents))
            self.assertEqual((errors, count), ([], len(documents)))
            (root / "docs/guide.md").write_text(
                "# Guide\n\n修复 CLI command parsing.\n", encoding="utf-8", newline="\n"
            )
            errors, _, _ = check_docs(root, set(documents))
            self.assertTrue(any("Han characters in canonical document prose" in error
                                for error in errors))
            (root / "docs/guide.md").write_text(
                "# Guide\n\n<div>中文</div>\n", encoding="utf-8", newline="\n"
            )
            errors, _, _ = check_docs(root, set(documents))
            self.assertTrue(any("Han characters in canonical document prose" in error
                                for error in errors))

    def test_engineering_paths(self):
        accepted = {
            "src/autonomy_requests.rs",
            "src/bin/bundle_export.rs",
            "tests/managed_writer_ingress.rs",
            "tests/fixtures/wp5b0/oracle.rs",
            "fixtures/G123/scenario.rs",
            "research/WP4/experiment.rs",
            "src/provider_admission_ledger.rs",
            "src/three_branch_study.rs",
            "tests/admission_canary_preparation.rs",
            "docs/wp5b0.md",
            "src/cancellation.rs",
            "src/s3_storage.rs",
        }
        self.assertEqual(check_engineering_paths(accepted), [])
        rejected = {
            "src/wp9.rs",
            "src/g2_admission.rs",
            "src/g3_c1_offline.rs",
            "tests/g2_canary_admission.rs",
            "src/bin/WP5b2a_export.rs",
            "tests/g2_b99_regression.rs",
            "tests/r1_new.rs",
            "src/exp02/worker.rs",
            "src/a3_frontier.rs",
            "src/c5s_mind_study.rs",
            "tests/b03j_ledger.rs",
            "tests/v9_b04_analysis.rs",
        }
        errors = check_engineering_paths(accepted | rejected)
        self.assertEqual(len(errors), len(rejected))
        for path in rejected:
            self.assertTrue(any(error.startswith(path + ":") for error in errors))

    def test_commit_subjects(self):
        for subject in ("docs: clarify the build matrix", "feat(api)!: change the contract", 'Revert "old change"'):
            self.assertTrue(valid_subject(subject), subject)
        for subject in ("update", "fix: fix again", "feat: ", "fixup! docs: clarify the build matrix", "unknown: add a file", "fix(cli): 修复 CLI 命令解析错误", "docs: 更新文档"):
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
