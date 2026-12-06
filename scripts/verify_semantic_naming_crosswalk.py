"""Deterministic validation for the Issue #47 case crosswalk.

The JSON inventory is evidence, not an allow-list. This checker validates its
one-to-one mapping against the current Cargo targets and Rust declarations,
while allowing future semantic targets/cases to be added deliberately.
"""

from __future__ import annotations

import json
import re
import tomllib
from pathlib import Path


CROSSWALK = Path("docs/development/semantic-naming-case-crosswalk.json")
OLD_FEATURES = ("r1-research-pilot", "g2-admission-offline")
OLD_CLI_SELECTORS = (
    "pilot-preflight-multinpc",
    "run-multinpc-vertical-slice",
    "run-multinpc-vertical-slice-reentry",
    "run-multinpc-live-bounded",
)


def _case_id(case: dict[str, object]) -> str:
    return "|".join(
        str(case[key]) for key in ("target", "path", "module", "name")
    )


def _cargo_targets(root: Path) -> set[str]:
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    names: set[str] = set()
    names.update(item["name"] for item in cargo.get("bin", []))
    names.update(item["name"] for item in cargo.get("test", []))
    return names


def verify_crosswalk(root: Path) -> list[str]:
    errors: list[str] = []
    path = root / CROSSWALK
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return [f"cannot read {CROSSWALK}: {error}"]

    if data.get("schema") != "semantic-naming-case-crosswalk/2":
        errors.append("unexpected crosswalk schema")
    for key in ("baseline_commit", "after_commit"):
        if not re.fullmatch(r"[0-9a-f]{40}", str(data.get(key, ""))):
            errors.append(f"{key} is not a full commit SHA")

    inventories = data.get("static_declaration_inventory", {})
    phase_ids: dict[str, set[str]] = {}
    for phase in ("before", "after"):
        inventory = inventories.get(phase, {})
        cases = inventory.get("cases", [])
        ids = [_case_id(case) for case in cases]
        phase_ids[phase] = set(ids)
        if len(ids) != len(set(ids)):
            errors.append(f"{phase} inventory contains duplicate case IDs")
        if inventory.get("count") != len(cases):
            errors.append(f"{phase} inventory count does not match cases")
        if inventory.get("ignored") != sum(bool(case.get("ignored")) for case in cases):
            errors.append(f"{phase} ignored count does not match cases")
        if inventory.get("operator_only") != sum(bool(case.get("operator_only")) for case in cases):
            errors.append(f"{phase} operator-only count does not match cases")
        for case in cases:
            if not all(key in case for key in ("target", "path", "module", "name", "ignored", "operator_only", "required_features")):
                errors.append(f"{phase} case is missing generated fields: {case}")
            if phase == "after":
                source = root / str(case["path"])
                if not source.is_file():
                    errors.append(f"after case source does not exist: {case['path']}")
                else:
                    text = source.read_text(encoding="utf-8")
                    if f"fn {case['name']}" not in text:
                        errors.append(f"after case function is absent: {case['id']}")
                    module_parts = str(case["module"]).split("::") if case["module"] else []
                    if any(
                        not re.search(rf"\bmod\s+{re.escape(part)}\b", text)
                        for part in module_parts
                    ):
                        errors.append(f"after case module is absent: {case['id']}")

    mappings = data.get("case_mappings", [])
    before_mapped = [item.get("before") for item in mappings]
    after_mapped = [item.get("after") for item in mappings]
    if len(before_mapped) != len(set(before_mapped)):
        errors.append("case mapping has duplicate before IDs")
    if len(after_mapped) != len(set(after_mapped)):
        errors.append("case mapping has duplicate after IDs")
    if not set(before_mapped) <= phase_ids.get("before", set()):
        errors.append("case mapping references an absent baseline ID")
    if not set(after_mapped) <= phase_ids.get("after", set()):
        errors.append("case mapping references an absent current ID")
    added = set(data.get("added_cases", []))
    removed = set(data.get("removed_cases", []))
    if phase_ids.get("after", set()) - set(after_mapped) != added:
        errors.append("added_cases is not the exact unmapped current inventory")
    if phase_ids.get("before", set()) - set(before_mapped) != removed:
        errors.append("removed_cases is not the exact unmapped baseline inventory")

    for item in mappings:
        expected_status = "unchanged" if item.get("before") == item.get("after") else "renamed"
        if item.get("status") != expected_status:
            errors.append(f"case mapping status is wrong: {item}")

    actual_targets = _cargo_targets(root)
    mapped_targets = {item["after"] for item in data.get("target_mappings", [])}
    if mapped_targets - actual_targets:
        errors.append(f"crosswalk maps to absent Cargo targets: {sorted(mapped_targets - actual_targets)}")
    if actual_targets - mapped_targets:
        errors.append(f"Cargo targets missing from crosswalk target mappings: {sorted(actual_targets - mapped_targets)}")

    active_files = [
        root / "Cargo.toml",
        root / ".cargo" / "config.toml",
        root / ".github" / "workflows" / "quality.yml",
        root / "src" / "bin" / "research_experiment_cli.rs",
        root / "docs" / "development" / "operator-runbook.md",
    ]
    active_text = "\n".join(
        file.read_text(encoding="utf-8") for file in active_files if file.is_file()
    )
    for old in OLD_FEATURES:
        if old in active_text:
            errors.append(f"retired active feature spelling remains: {old}")
    for old in OLD_CLI_SELECTORS:
        if old in active_text:
            errors.append(f"retired active CLI selector remains: {old}")

    rust_files = list((root / "src").rglob("*.rs")) + list((root / "tests").rglob("*.rs"))
    rust_text = "\n".join(file.read_text(encoding="utf-8") for file in rust_files)
    retired_code = (
        r"(?m)^\s*(?:pub\s+)?fn\s+g2_authority_commit_witness\b",
        r"(?m)^\s*mod\s+b03k_tests\b",
        r"\b(?:BoundedMultinpcLedger|MultinpcProviderExchange)\b",
        r"(?m)^\s*fn\s+(?:g2_b03|b03d_|b03g_)",
    )
    for pattern in retired_code:
        if re.search(pattern, rust_text):
            errors.append(f"retired active Rust identifier remains: {pattern}")

    runner = (root / "src/bin/offline_admission_runner.rs").read_text(encoding="utf-8")
    identity_test = (root / "tests/admission_identity_and_reuse.rs").read_text(encoding="utf-8")
    if '"runner": "wp4ab_g2_admission"' in runner:
        errors.append("retired offline admission runner identity remains active")
    for text, required in (
        (runner, ('"g2.admission.offline-runner/2"', '"runner": "offline-admission-runner"', '"feature": "offline-admission"')),
        (identity_test, ('"g2.admission.offline-runner/2"', '"runner"], "offline-admission-runner"', '"feature"], "offline-admission"')),
    ):
        for token in required:
            if token not in text:
                errors.append(f"offline admission contract token missing: {token}")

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
            if item[phase].get("ignored") != ignored or item[phase].get("operator_only") != operator_only:
                errors.append(f"execution matrix classifications are wrong: {key}/{phase}")
        if key.startswith("windows-"):
            partition_evidence = item.get("nextest_skipped_per_partition", {})
            partitions = (
                partition_evidence.get("before", [])
                + partition_evidence.get("after", [])
                if isinstance(partition_evidence, dict)
                else []
            )
            if len(partitions) != 4:
                errors.append(f"Windows partition evidence is missing: {key}")
            elif any(part.get("tests_run", 0) + part.get("skipped", 0) <= 0 for part in partitions):
                errors.append(f"Windows partition evidence is invalid: {key}")
        source = f"{item['before']['source']} {item['after']['source']}"
        if "CI #142" not in source or "CI #189" not in source:
            errors.append(f"execution matrix lacks CI #142/#189 evidence: {key}")

    return errors


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    failures = verify_crosswalk(root)
    for failure in failures:
        print(failure)
    raise SystemExit(1 if failures else 0)
