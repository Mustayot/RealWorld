"""Check migration snapshot identities and record current nextest discovery."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

from compare_regression_runners import nextest_inventory
from verify_semantic_naming_crosswalk import CROSSWALK, _case_id, _cargo_targets


CONFIGURATIONS = {
    "default": (),
    "live-model": ("live-model",),
    "offline-admission": ("offline-admission",),
    "research": ("research-pilot", "offline-admission"),
    "fault-injection": ("fault-injection",),
    "test-authority": ("test-authority", "offline-admission"),
}


def _effective_features(features) -> set[str]:
    effective = set(features)
    if "research-pilot" in effective:
        effective.add("live-model")
    return effective


def _expected_configurations(case: dict, platform: str) -> set[str]:
    if case.get("platform") and case["platform"] != platform:
        return set()
    required = _effective_features(case["required_features"])
    excluded = set(case.get("excluded_features", []))
    return {
        name
        for name, features in CONFIGURATIONS.items()
        if required <= _effective_features(features)
        and not excluded & _effective_features(features)
    }


def _listing(root: Path, features: tuple[str, ...]) -> dict:
    command = [
        "cargo", "nextest", "list", "--locked", "--offline",
        "--lib", "--bins", "--tests", "--profile", "ci",
        "--message-format", "json",
    ]
    if features:
        command.extend(["--features", ",".join(features)])
    completed = subprocess.run(
        command, cwd=root, check=True, capture_output=True, text=True,
    )
    inventory, _ = nextest_inventory(completed.stdout)
    return {
        "::".join(key): {name: ignored for name, ignored in sorted(cases.items())}
        for key, cases in sorted(inventory.items())
    }


def _suite_key(case: dict, targets: dict[str, dict[str, str]]) -> str:
    target = str(case["target"])
    if target == "lib":
        return "lib::" + targets["lib"]["package"]
    item = targets.get(target)
    if item is None:
        raise ValueError(f"case references unknown target: {target}")
    return f"{item['kind']}::{target}"


def _test_name(case: dict) -> str:
    if "nextest_name" in case:
        return str(case["nextest_name"])
    parts = []
    if case["target"] == "lib":
        path = Path(str(case["path"]))
        parts.extend(path.with_suffix("").relative_to("src").parts)
    if case["module"]:
        parts.append(str(case["module"]))
    parts.append(str(case["name"]))
    return "::".join(parts)


def _compare(
    cases: list[dict], targets: dict, listings: dict, platform: str
):
    errors = []
    observed_ids = set()
    skipped_platform_cases = []
    historical_keys = set()
    observations = {}
    feature_mismatches = []
    for case in cases:
        case_id = _case_id(case)
        suite = _suite_key(case, targets)
        identity = _test_name(case)
        key = (suite, identity)
        if key in historical_keys:
            errors.append(f"duplicate historical nextest identity: {key}")
        historical_keys.add(key)
        expected = _expected_configurations(case, platform)
        if case.get("platform") and case["platform"] != platform:
            skipped_platform_cases.append(case_id)
        elif not expected:
            errors.append(f"no supported feature configuration for {case_id}")
        observed = []
        for configuration, features in CONFIGURATIONS.items():
            discovered = listings[configuration].get(suite, {})
            if identity not in discovered:
                continue
            observed.append({
                "configuration": configuration,
                "features": list(features),
                "identity": identity,
            })
            observed_ids.add(case_id)
            if bool(discovered[identity]) != bool(case["ignored"]):
                errors.append(
                    f"ignored classification differs for {case_id} in {configuration}"
                )
        actual = {item["configuration"] for item in observed}
        if actual != expected:
            feature_mismatches.append(case_id)
            errors.append(
                f"discovery differs for {case_id}: "
                f"missing={sorted(expected - actual)}; "
                f"unexpected={sorted(actual - expected)}"
            )
        observations[case_id] = {
            "recorded_required_features": case["required_features"],
            "excluded_features": case.get("excluded_features", []),
            "expected_configurations": sorted(expected),
            "observed": observed,
        }
    discovered_keys = _discovered_keys(listings)
    extra_keys = sorted(discovered_keys - historical_keys)
    if extra_keys:
        errors.append(
            "current nextest discovery contains identities absent from the "
            "revision-bound migration snapshot: "
            + ", ".join(f"{suite}::{name}" for suite, name in extra_keys)
        )
    return errors, {
        "historical_cases_checked": len(cases),
        "historical_cases_observed": len(observed_ids),
        "current_inventory_cases": len(discovered_keys),
        "current_inventory_extra_cases": len(extra_keys),
        "extra_case_identities": [f"{suite}::{name}" for suite, name in extra_keys],
        "feature_mismatch_count": len(feature_mismatches),
        "feature_mismatch_case_ids": feature_mismatches,
        "case_observations": observations,
        "skipped_platform_cases": skipped_platform_cases,
        "extra_cases_are_allowed": False,
        "snapshot_strict": True,
        "historical_comparison": "performed",
    }


def _discovered_keys(listings: dict) -> set[tuple[str, str]]:
    return {
        (suite, name)
        for listing in listings.values()
        for suite, cases_for_suite in listing.items()
        for name in cases_for_suite
    }


def _evaluate_discovery(cases: list[dict], targets: dict, listings: dict,
                        platform: str, relevant_changes: list[str]):
    if not relevant_changes:
        return _compare(cases, targets, listings, platform)
    # Historical evidence is not a permanent allow-list. Ordinary CI and the
    # live repository rules still govern evolved source and test coverage.
    return [], {
        "historical_comparison": "not_applicable_evolved_tree",
        "historical_cases_checked": 0,
        "current_inventory_cases": len(_discovered_keys(listings)),
        "snapshot_strict": False,
    }


def _post_snapshot_relevant_changes(root: Path, revision: str) -> list[str]:
    changed = subprocess.check_output(
        ["git", "diff", "--no-renames", "--name-only", f"{revision}..HEAD"],
        cwd=root,
        text=True,
    ).splitlines()
    prefixes = ("src/", "tests/")
    exact = {"Cargo.toml", "Cargo.lock", "build.rs", ".cargo/config.toml", ".config/nextest.toml"}
    return sorted(
        path for path in changed
        if path.startswith(prefixes) or path in exact
    )


def verify_discovery(root: Path, report_path: Path | None = None) -> list[str]:
    crosswalk = json.loads((root / CROSSWALK).read_text(encoding="utf-8"))
    current_revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    relevant_changes = _post_snapshot_relevant_changes(root, crosswalk["after_commit"])
    strict_snapshot = not relevant_changes
    cases = crosswalk["static_declaration_inventory"]["after"]["cases"]
    targets = _cargo_targets(root)
    listings = {
        name: _listing(root, features)
        for name, features in CONFIGURATIONS.items()
    }
    current_platform = "windows" if sys.platform.startswith("win") else "linux"
    errors, results = _evaluate_discovery(
        cases, targets, listings, current_platform, relevant_changes,
    )
    if report_path is not None:
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report = {
            "schema": "semantic-naming-nextest-discovery/1",
            "revision": current_revision,
            "crosswalk_after_commit": crosswalk["after_commit"],
            "post_snapshot_relevant_changes": relevant_changes,
            "snapshot_strict": strict_snapshot,
            "configurations": {
                name: {
                    "features": list(features),
                    "suite_count": len(listings[name]),
                    "case_count": sum(map(len, listings[name].values())),
                }
                for name, features in CONFIGURATIONS.items()
            },
            **results,
        }
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--report", type=Path, default=Path("target/semantic-naming-discovery.json"),
    )
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    failures = verify_discovery(root, root / args.report)
    for failure in failures:
        print(failure)
    if not failures:
        print("Verified current Cargo/nextest discovery; exact historical comparison applies to the migration snapshot")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
