"""Positive and negative regression cases for the repository checker."""

import json
import re
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from check_repository import check_docs, check_engineering_paths, parse_document, valid_subject
from verify_semantic_naming_crosswalk import (
    CROSSWALK, OLD_CLI_SELECTORS, _cargo_targets, _retired_interface_errors,
    _target_contract_errors, verify_crosswalk,
)


class RepositoryChecks(unittest.TestCase):
    def test_semantic_cargo_target_names(self):
        root = Path(__file__).resolve().parents[1]
        cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
        targets = cargo.get("bin", []) + cargo.get("test", [])
        names = [target["name"] for target in targets]
        self.assertEqual(len(names), len(set(names)), "duplicate Cargo target name")
        paths = [target["path"] for target in targets]
        self.assertEqual(len(paths), len(set(paths)), "duplicate Cargo target path")
        for target in targets:
            self.assertTrue((root / target["path"]).is_file(), target["path"])
            self.assertRegex(target["name"], r"^[a-z][a-z0-9]*(?:[-_][a-z0-9]+)*$")
        crosswalk = json.loads((root / CROSSWALK).read_text(encoding="utf-8"))
        retired_target_names = {item["before"] for item in crosswalk["target_mappings"]}
        self.assertTrue(retired_target_names.isdisjoint(names))

        # Feature spellings are checked as active Cargo/config interfaces below.
        # They are deliberately excluded from this Rust-symbol scan because the
        # protected admission fixtures retain the historical spelling in their
        # registered world, pack, and branch identities.
        retired_symbols = (
            "BOpportunitySpec", "BPlanStep", "BPlanSpec", "BAutonomyReport",
            "create_wp3_a1_scenario", "create_wp3_a2_scenario", "create_wp3_a3_scenario",
            "create_wp3_b_scenario", "create_wp3_c_scenario", "create_c_scenario",
            "create_b_opportunity",
            "propose_b_plan", "run_b_autonomy", "replan_b_plan",
            "run_g3_c0_offline", "run_g3_c1_offline",
        )
        active_files = list((root / "src").rglob("*.rs")) + list((root / "tests").glob("*.rs"))
        for path in active_files:
            text = path.read_text(encoding="utf-8")
            for symbol in retired_symbols:
                self.assertNotIn(symbol, text, f"retired engineering name in {path}: {symbol}")

    def test_semantic_target_guard_allows_future_semantic_targets(self):
        root = Path(__file__).resolve().parents[1]
        crosswalk = json.loads((root / CROSSWALK).read_text(encoding="utf-8"))
        targets = _cargo_targets(root)
        future = dict(targets)
        future["future-semantic-test"] = {
            "kind": "test", "path": "tests/future_semantic_test.rs", "package": "realworld"
        }
        self.assertEqual(_target_contract_errors(future, crosswalk), [])
        resurrected = dict(targets)
        resurrected["g2_admission_runner"] = {
            "kind": "test", "path": "tests/future_semantic_test.rs", "package": "realworld"
        }
        self.assertTrue(_target_contract_errors(resurrected, crosswalk))

    def test_metadata_rejects_duplicate_target_before_indexing(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            metadata = {"packages": [{
                "manifest_path": str(root / "Cargo.toml"),
                "name": "realworld",
                "targets": [
                    {"name": "shared", "kind": ["bin"], "src_path": str(root / "src/bin/shared.rs")},
                    {"name": "shared", "kind": ["test"], "src_path": str(root / "tests/shared.rs")},
                ],
            }]}
            with patch("verify_semantic_naming_crosswalk.subprocess.check_output",
                       return_value=json.dumps(metadata)):
                with self.assertRaisesRegex(ValueError, "duplicate current Cargo target name: shared"):
                    _cargo_targets(root)

    def test_retired_cli_selectors_cannot_reappear(self):
        self.assertEqual(len(OLD_CLI_SELECTORS), 32)
        for selector in OLD_CLI_SELECTORS:
            with self.subTest(selector=selector):
                self.assertIn(
                    f"retired active spelling remains: {selector}",
                    _retired_interface_errors(f'"{selector}" => handler()'),
                )
        self.assertEqual(_retired_interface_errors('"run-admitted-offline-study" => handler()'), [])

    def test_semantic_naming_crosswalk(self):
        root = Path(__file__).resolve().parents[1]
        self.assertEqual(verify_crosswalk(root), [])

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

    def assert_project_skills(self, root):
        skills = root / ".agents" / "skills"
        directories = {path.name: path for path in skills.iterdir() if path.is_dir()}
        self.assertTrue(directories, "no project skills found")
        index = (root / "docs" / "agents" / "skills.md").read_text(encoding="utf-8")
        routes = re.findall(r"\.\./\.\./\.agents/skills/([^/]+)/SKILL\.md", index)
        self.assertCountEqual(routes, directories.keys(), "skill routing index mismatch")
        for name, path in sorted(directories.items()):
            with self.subTest(skill=name):
                self.assertRegex(name, r"^rw-[a-z0-9]+(?:-[a-z0-9]+)*$")
                entry = path / "SKILL.md"
                self.assertTrue(entry.is_file(), f"missing skill entry: {name}")
                errors, _, _ = parse_document(entry.relative_to(root).as_posix(), entry.read_bytes())
                self.assertEqual(errors, [])
                metadata = (path / "agents" / "openai.yaml").read_text(encoding="utf-8")
                # The project uses a simple block-style policy mapping. Do
                # not accept an invocation setting under an unrelated key.
                policy = re.findall(r"(?m)^policy:[ \t]*\n((?: +[^\n]*\n)*)", metadata)
                self.assertEqual(len(policy), 1, f"missing or duplicate policy: {name}")
                fields = [line.strip() for line in policy[0].splitlines()
                          if line.strip().startswith("allow_implicit_invocation:")]
                self.assertEqual(fields, ["allow_implicit_invocation: true"])

    def test_project_skill_invocation_policy(self):
        self.assert_project_skills(Path(__file__).resolve().parents[1])

    def test_project_skill_inventory_can_grow(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            index = root / "docs" / "agents" / "skills.md"
            index.parent.mkdir(parents=True)
            for name in ("rw-example", "rw-another"):
                skill = root / ".agents" / "skills" / name
                (skill / "agents").mkdir(parents=True)
                (skill / "SKILL.md").write_text(
                    f"---\nname: {name}\ndescription: Example task\n---\n\n# Example\n",
                    encoding="utf-8", newline="\n")
                (skill / "agents" / "openai.yaml").write_text(
                    "policy:\n  allow_implicit_invocation: true\n",
                    encoding="utf-8", newline="\n")
            example = root / ".agents" / "skills" / "rw-example"
            (example / "references").mkdir()
            (example / "references" / "guide.md").write_text(
                "# Guide\n", encoding="utf-8", newline="\n")
            routes = ("[Example](../../.agents/skills/rw-example/SKILL.md)\n"
                      "[Another](../../.agents/skills/rw-another/SKILL.md)\n")
            index.write_text(routes, encoding="utf-8", newline="\n")
            self.assert_project_skills(root)
            index.write_text(routes.splitlines()[0] + "\n", encoding="utf-8", newline="\n")
            with self.assertRaises(AssertionError):
                self.assert_project_skills(root)
            index.write_text(routes, encoding="utf-8", newline="\n")

    def test_project_skill_standard_style(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            path = ".agents/skills/rw-example/SKILL.md"
            target = root / path
            target.parent.mkdir(parents=True)
            raw = "---\nname: rw-example\ndescription: Example\n---\n\n# Example\n"
            target.write_text(raw, encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, {path})
            self.assertEqual(errors, [])
            target.write_text(raw + "\n### Jump\n\n```\nexample\n```\n",
                              encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, {path})
            self.assertTrue(any("skipped heading" in error for error in errors))
            self.assertTrue(any("requires a language" in error for error in errors))
            target.write_text(raw.replace("name: rw-example", "name: wrong"),
                              encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, {path})
            self.assertTrue(any("invalid project skill front matter" in error for error in errors))
            target.write_text(raw.replace("description: Example", "description: \u4e2d\u6587"),
                              encoding="utf-8", newline="\n")
            errors, _, _ = check_docs(root, {path})
            self.assertTrue(any("Han characters" in error for error in errors))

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
