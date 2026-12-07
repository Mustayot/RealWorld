"""Deterministic validation for Issue #47 migration evidence and live rules.

The JSON crosswalk is a revision-bound historical record.  It validates its
internal one-to-one mapping and the recorded CI evidence, but it is not a
permanent allow-list of today's Cargo targets or tests. Exact snapshot test
identity is checked by verify_semantic_naming_discovery.py through cargo-nextest.
"""

from __future__ import annotations

import json
import re
import subprocess
from pathlib import Path

CROSSWALK = Path("docs/development/semantic-naming-case-crosswalk.json")

OLD_FEATURES = ("r1-research-pilot", "g2-admission-offline")
OLD_CLI_SELECTORS = (
    "run-g2-admitted-offline",
    "run-g2-b03d-offline",
    "prepare-g2-b03e",
    "prepare-g2-b03f-canary",
    "prepare-g2-b03g-canary",
    "run-g2-b03h-c0",
    "run-g2-b03i-c0",
    "run-g2-b03j-c0",
    "freeze-g2-b03e",
    "execute-g2-b03e",
    "run-g2-b03e-offline",
    "run-g3-c1-offline",
    "run-g3-c1r-offline",
    "run-g3-c1r2-offline",
    "run-g3-c1r3-offline",
    "run-g3-c1r4-offline",
    "prepare-g3-c1r3-release",
    "prepare-g3-c1r4-release",
    "run-g3-c1-real",
    "run-g3-c1r-real",
    "run-g3-c1r2-real",
    "run-g3-c1r3-real",
    "run-g3-c1r4-real",
    "run-g1-s1-research-once",
    "pilot-preflight-s1-user-message",
    "pilot-replay-s1-run06-content",
    "pilot-preflight-multinpc",
    "run-g1-multinpc-vertical-slice",
    "run-g1-multinpc-vertical-slice-reentry",
    "run-g1-multinpc-live-bounded",
    "pilot-preflight-s1",
    "pilot-preflight-s1-live-bridge",
)
OLD_SOURCE_FLAGS = ("--r1-db", "--wp4a-db", "--wp4a-registry")
OLD_TEST_IDENTIFIERS = (
    "c5_action_comparison_tests",
    "c5_action_comparison_distinguishes_kind_and_parameters",
    "c5_action_comparison_returns_null_for_missing_or_incomplete_cells",
    "c5_strict_comparator_rejects_invalid_required_fields_and_unknown_actions",
    "c5_strict_comparator_canonicalizes_interact_defaults_and_full_semantic_decisions",
    "c4_belief_proposal_rejects_foreign_receipt_and_accepts_authority_refutation",
    "c4c_authority_requires_typed_fact_assert_and_legal_subject",
    "c4c_authority_selector_rejects_utterance_payload_and_accepts_typed_fact",
)


def _case_id(case: dict[str, object]) -> str:
    return "|".join(str(case[key]) for key in ("target", "path", "module", "name"))


def _cargo_targets(root: Path) -> dict[str, dict[str, str]]:
    """Return the targets Cargo actually exposes, including auto-discovered tests."""
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--no-deps",
                "--locked",
                "--format-version",
                "1",
            ],
            cwd=root,
            text=True,
        )
    )
    package = next(
        package
        for package in metadata["packages"]
        if Path(package["manifest_path"]).resolve() == (root / "Cargo.toml").resolve()
    )
    targets: dict[str, dict[str, str]] = {}
    for target in package["targets"]:
        kinds = set(target["kind"])
        if "lib" in kinds:
            key = "lib"
            kind = "lib"
        elif "bin" in kinds:
            key = str(target["name"])
            kind = "bin"
        elif "test" in kinds:
            key = str(target["name"])
            kind = "test"
        else:
            continue
        if key in targets:
            raise ValueError(f"duplicate current Cargo target name: {key}")
        targets[key] = {
            "kind": kind,
            "path": str(
                Path(target["src_path"]).resolve().relative_to(root.resolve())
            ).replace("\\", "/"),
            "package": str(package["name"]),
        }
    return targets


def _target_contract_errors(
    targets: dict[str, dict[str, str]], crosswalk: dict[str, object]
) -> list[str]:
    errors: list[str] = []
    names = list(targets)
    paths = [item["path"] for name, item in targets.items() if name != "lib"]
    if len(paths) != len(set(paths)):
        errors.append("duplicate current Cargo target path")
    for name, item in targets.items():
        if not re.fullmatch(r"[a-z][a-z0-9]*(?:[-_][a-z0-9]+)*", name):
            errors.append(f"invalid current Cargo target name: {name}")
    retired = {str(item["before"]) for item in crosswalk.get("target_mappings", [])}
    active = set(names)
    if retired & active:
        errors.append(f"retired Cargo target is active again: {sorted(retired & active)}")
    return errors


def _validate_historical_inventory(data: dict[str, object]) -> list[str]:
    errors: list[str] = []
    if data.get("schema") != "semantic-naming-case-crosswalk/2":
        errors.append("unexpected crosswalk schema")
    for key in ("baseline_commit", "after_commit"):
        if not re.fullmatch(r"[0-9a-f]{40}", str(data.get(key, ""))):
            errors.append(f"{key} is not a full commit SHA")

    inventories = data.get("static_declaration_inventory", {})
    phase_ids: dict[str, set[str]] = {}
    phase_cases: dict[str, dict[str, dict[str, object]]] = {}
    valid_platforms = {"linux", "windows"}
    feature_fields = ("required_features", "excluded_features", "original_required_features")
    for phase in ("before", "after"):
        inventory = inventories.get(phase, {})
        cases = inventory.get("cases", [])
        ids = [_case_id(case) for case in cases]
        phase_cases[phase] = {case_id: case for case_id, case in zip(ids, cases)}
        phase_ids[phase] = set(ids)
        if len(ids) != len(set(ids)):
            errors.append(f"{phase} inventory contains duplicate case IDs")
        if inventory.get("count") != len(cases):
            errors.append(f"{phase} inventory count does not match cases")
        for field in ("ignored", "operator_only"):
            if inventory.get(field) != sum(bool(case.get(field)) for case in cases):
                errors.append(f"{phase} {field} count does not match cases")
        for case in cases:
            case_id = _case_id(case)
            if case.get("id") != case_id:
                errors.append(f"{phase} case id does not match generated identity: {case}")
            if not isinstance(case.get("ignored"), bool) or not isinstance(case.get("operator_only"), bool):
                errors.append(f"{phase} case classifications are not boolean: {case}")
            for field in feature_fields:
                if field in case and (
                    not isinstance(case[field], list)
                    or not all(isinstance(value, str) and value for value in case[field])
                ):
                    errors.append(f"{phase} case has invalid feature metadata: {case}")
            if "platform" in case and case["platform"] not in valid_platforms:
                errors.append(f"{phase} case has invalid platform: {case}")
            if "nextest_name" in case and (
                not isinstance(case["nextest_name"], str) or not case["nextest_name"]
            ):
                errors.append(f"{phase} case has invalid nextest identity: {case}")
            required = (
                "target",
                "path",
                "module",
                "name",
                "ignored",
                "operator_only",
                "required_features",
            )
            if not all(key in case for key in required):
                errors.append(f"{phase} case is missing generated fields: {case}")

    mappings = data.get("case_mappings", [])
    before_mapped = [item.get("before") for item in mappings]
    after_mapped = [item.get("after") for item in mappings]
    if len(before_mapped) != len(set(before_mapped)):
        errors.append("case mapping has duplicate before IDs")
    if len(after_mapped) != len(set(after_mapped)):
        errors.append("case mapping has duplicate after IDs")
    if not set(before_mapped) <= phase_ids["before"]:
        errors.append("case mapping references an absent baseline ID")
    if not set(after_mapped) <= phase_ids["after"]:
        errors.append("case mapping references an absent current ID")
    if phase_ids["after"] - set(after_mapped) != set(data.get("added_cases", [])):
        errors.append("added_cases is not the exact unmapped current inventory")
    if phase_ids["before"] - set(before_mapped) != set(data.get("removed_cases", [])):
        errors.append("removed_cases is not the exact unmapped baseline inventory")
    target_map: dict[str, set[str]] = {}
    for target_mapping in data.get("target_mappings", []):
        target_map.setdefault(target_mapping.get("before"), set()).add(target_mapping.get("after"))
    path_map = {item.get("before"): item.get("after") for item in data.get("path_mappings", [])}
    for item in mappings:
        before_id = item.get("before")
        after_id = item.get("after")
        before_case = phase_cases["before"].get(before_id)
        after_case = phase_cases["after"].get(after_id)
        if before_case is None or after_case is None:
            continue
        expected_targets = target_map.get(before_case["target"], {before_case["target"]})
        expected_path = path_map.get(before_case["path"], before_case["path"])
        if after_case["target"] not in expected_targets:
            errors.append(f"case mapping target disagrees with target_mappings: {item}")
        if after_case["path"] != expected_path:
            errors.append(f"case mapping path disagrees with path_mappings: {item}")
        for field in ("ignored", "operator_only"):
            if before_case[field] != after_case[field]:
                errors.append(f"case mapping {field} classification changed: {item}")
        if before_case.get("platform") and after_case.get("platform") and before_case["platform"] != after_case["platform"]:
            errors.append(f"case mapping platform changed without an explicit platform migration: {item}")
        expected = "unchanged" if before_id == after_id else "renamed"
        if item.get("status") != expected:
            errors.append(f"case mapping status is wrong: {item}")

    targets = data.get("target_mappings", [])
    target_after = [item.get("after") for item in targets]
    if len(target_after) != len(set(target_after)):
        errors.append("target mapping has duplicate current selectors")
    return errors


def _active_files(root: Path) -> list[Path]:
    return [
        root / "Cargo.toml",
        root / ".cargo" / "config.toml",
        root / ".github" / "workflows" / "quality.yml",
        root / "src" / "bin" / "research_experiment_cli.rs",
        root / "src" / "bin" / "source_inventory.rs",
        root / "tests" / "source_inventory.rs",
        root / "docs" / "development" / "operator-runbook.md",
    ]


def _retired_interface_errors(active_text: str) -> list[str]:
    return [
        f"retired active spelling remains: {old}"
        for old in OLD_FEATURES + OLD_CLI_SELECTORS + OLD_SOURCE_FLAGS
        if old in active_text
    ]


def _active_rule_errors(root: Path, data: dict[str, object]) -> list[str]:
    errors: list[str] = []
    active_text = "\n".join(
        path.read_text(encoding="utf-8")
        for path in _active_files(root)
        if path.is_file()
    )
    errors.extend(_retired_interface_errors(active_text))

    rust_files = list((root / "src").rglob("*.rs")) + list(
        (root / "tests").rglob("*.rs")
    )
    rust_text = "\n".join(
        path.read_text(encoding="utf-8") for path in rust_files
    )
    retired_code = (
        r"(?m)^\s*(?:pub\s+)?fn\s+g2_authority_commit_witness\b",
        r"(?m)^\s*mod\s+b03k_tests\b",
        r"\b(?:BoundedMultinpcLedger|MultinpcProviderExchange)\b",
        r"(?m)^\s*fn\s+(?:g2_b03|b03d_|b03g_)",
    )
    for pattern in retired_code:
        if re.search(pattern, rust_text):
            errors.append(f"retired active Rust identifier remains: {pattern}")
    for token in OLD_TEST_IDENTIFIERS:
        if token in rust_text:
            errors.append(f"retired active test identifier remains: {token}")
    if "G2AdmissionLedger::commit_success_with_witness" in rust_text:
        errors.append("obsolete diagnostic type name remains active")

    runner = (root / "src/bin/offline_admission_runner.rs").read_text(
        encoding="utf-8"
    )
    identity_test = (root / "tests/admission_identity_and_reuse.rs").read_text(
        encoding="utf-8"
    )
    if '"runner": "wp4ab_g2_admission"' in runner:
        errors.append("retired offline admission runner identity remains active")
    for text, required in (
        (
            runner,
            (
                '"g2.admission.offline-runner/2"',
                '"runner": "offline-admission-runner"',
                '"feature": "offline-admission"',
            ),
        ),
        (
            identity_test,
            (
                '"g2.admission.offline-runner/2"',
                '"runner"], "offline-admission-runner"',
                '"feature"], "offline-admission"',
            ),
        ),
    ):
        for token in required:
            if token not in text:
                errors.append(f"offline admission contract token missing: {token}")

    return errors


def _matrix_errors(data: dict[str, object]) -> list[str]:
    errors: list[str] = []
    matrix = {item.get("id"): item for item in data.get("execution_matrix", [])}
    expected = {
        "windows-default-nextest-ci": (712, 712, 4, 3),
        "ubuntu-default-nextest-ci": (715, 715, 4, 3),
        "windows-research-nextest-ci": (844, 845, 17, 11),
        "ubuntu-research-nextest-ci": (847, 848, 17, 11),
    }
    for key, (before, after, ignored, operator_only) in expected.items():
        item = matrix.get(key)
        if not item:
            errors.append(f"missing execution matrix row: {key}")
            continue
        if item["before"]["ordinary"] != before or item["after"]["ordinary"] != after:
            errors.append(f"execution matrix ordinary totals are wrong: {key}")
        for phase in ("before", "after"):
            if (
                item[phase].get("ignored") != ignored
                or item[phase].get("operator_only") != operator_only
            ):
                errors.append(f"execution matrix classifications are wrong: {key}/{phase}")
        if key.startswith("windows-"):
            evidence = item.get("nextest_skipped_per_partition", {})
            partitions = (
                evidence.get("before", []) + evidence.get("after", [])
                if isinstance(evidence, dict)
                else []
            )
            if len(partitions) != 4:
                errors.append(f"Windows partition evidence is missing: {key}")
            elif any(
                part.get("tests_run", 0) + part.get("skipped", 0) <= 0
                for part in partitions
            ):
                errors.append(f"Windows partition evidence is invalid: {key}")
        source = f"{item['before']['source']} {item['after']['source']}"
        if "CI #142" not in source or "CI #189" not in source:
            errors.append(f"execution matrix lacks CI #142/#189 evidence: {key}")
    return errors


def verify_crosswalk(root: Path) -> list[str]:
    try:
        data = json.loads((root / CROSSWALK).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return [f"cannot read {CROSSWALK}: {error}"]
    errors = _validate_historical_inventory(data)
    try:
        targets = _cargo_targets(root)
    except ValueError as error:
        errors.append(str(error))
    else:
        errors.extend(_target_contract_errors(targets, data))
    errors.extend(_active_rule_errors(root, data))
    errors.extend(_matrix_errors(data))
    return errors


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    failures = verify_crosswalk(root)
    for failure in failures:
        print(failure)
    raise SystemExit(1 if failures else 0)
