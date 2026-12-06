"""Validate the historical case inventory against real nextest discovery.

This is deliberately separate from the historical crosswalk validator.  The
crosswalk records a revision-bound migration; this checker asks Cargo/nextest
what the checked-out revision actually exposes for each supported feature
configuration.  Extra current tests/targets are reported as legal evolution,
not as migration failures.
"""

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


def _effective_features(features: tuple[str, ...]) -> set[str]:
    effective = set(features)
    if "research-pilot" in effective:
        effective.add("live-model")
    return effective


def _listing(root: Path, features: tuple[str, ...]) -> dict:
    command = [
        "cargo",
        "nextest",
        "list",
        "--locked",
        "--offline",
        "--lib",
        "--bins",
        "--tests",
        "--profile",
        "ci",
        "--message-format",
        "json",
    ]
    if features:
        command.extend(["--features", ",".join(features)])
    completed = subprocess.run(
        command,
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )
    inventory, _ = nextest_inventory(completed.stdout)
    return {
        "::".join(key): {name: ignored for name, ignored in sorted(cases.items())}
        for key, cases in sorted(inventory.items())
    }


def _suite_key(case: dict[str, object], targets: dict[str, dict[str, str]]) -> str:
    target = str(case["target"])
    if target == "lib":
        return "lib::" + targets["lib"]["package"]
    item = targets.get(target)
    if item is None:
        raise ValueError(f"case references unknown target: {target}")
    return f"{item['kind']}::{target}"


def _test_name(case: dict[str, object]) -> str:
    module = str(case["module"])
    return f"{module}::{case['name']}" if module else str(case["name"])


def verify_discovery(root: Path, report_path: Path | None = None) -> list[str]:
    crosswalk = json.loads((root / CROSSWALK).read_text(encoding="utf-8"))
    cases = crosswalk["static_declaration_inventory"]["after"]["cases"]
    targets = _cargo_targets(root)
    listings = {
        name: _listing(root, features)
        for name, features in CONFIGURATIONS.items()
    }
    errors: list[str] = []
    observed_ids: set[str] = set()
    skipped_platform_cases: list[str] = []
    current_platform = "windows" if sys.platform.startswith("win") else "linux"

    for case in cases:
        case_id = _case_id(case)
        if case.get("platform") and case["platform"] != current_platform:
            skipped_platform_cases.append(case_id)
            continue
        try:
            suite = _suite_key(case, targets)
        except ValueError as error:
            errors.append(str(error))
            continue
        expected_name = _test_name(case)
        required = set(case["required_features"])
        matches: list[str] = []
        observations: dict[str, list[str]] = {}
        for configuration, features in CONFIGURATIONS.items():
            discovered = listings[configuration].get(suite, {})
            candidates = [
                name
                for name in discovered
                if name == expected_name or name.endswith("::" + expected_name)
            ]
            if len(candidates) > 1:
                errors.append(
                    f"multiple nextest identities match {case_id} in {configuration}: "
                    f"{sorted(candidates)}"
                )
            if candidates:
                actual_name = candidates[0]
                matches.append(configuration)
                observed_ids.add(case_id)
                observations[configuration] = [actual_name]
                if bool(discovered[actual_name]) != bool(case["ignored"]):
                    errors.append(
                        f"ignored classification differs for {case_id} in {configuration}"
                    )
        if not matches:
            errors.append(
                f"case is absent from all real nextest inventories: "
                f"{suite}::{expected_name}"
            )
        elif required and not any(
            required <= _effective_features(set(CONFIGURATIONS[name]))
            for name in matches
        ):
            errors.append(f"no matching feature configuration for {case_id}")

    feature_observations = {}
    feature_mismatches = []
    for case in cases:
        case_id = _case_id(case)
        required = sorted(case["required_features"])
        suite = _suite_key(case, targets)
        expected_name = _test_name(case)
        observed = []
        for configuration, features in CONFIGURATIONS.items():
            discovered = listings[configuration].get(suite, {})
            candidates = [
                name for name in discovered
                if name == expected_name or name.endswith("::" + expected_name)
            ]
            if candidates:
                observed.append(
                    {
                        "configuration": configuration,
                        "features": list(features),
                        "identity": candidates[0],
                    }
                )
        feature_observations[case_id] = {
            "recorded_required_features": required,
            "observed": observed,
        }
        if observed:
            minimum = min(
                (len(item["features"]), item["features"])
                for item in observed
            )[1]
            if sorted(_effective_features(set(minimum))) != sorted(required):
                feature_mismatches.append(case_id)

    historical_keys = {
        f"{_suite_key(case, targets)}|{_test_name(case)}"
        for case in cases
    }
    discovered_keys = {
        f"{suite}|{name}"
        for listing in listings.values()
        for suite, cases_for_suite in listing.items()
        for name in cases_for_suite
    }
    extras = len(discovered_keys - historical_keys)
    if report_path is not None:
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(
            json.dumps(
                {
                    "schema": "semantic-naming-nextest-discovery/1",
                    "revision": subprocess.check_output(
                        ["git", "rev-parse", "HEAD"], cwd=root, text=True
                    ).strip(),
                    "crosswalk_after_commit": crosswalk["after_commit"],
                    "configurations": {
                        name: {
                            "features": list(features),
                            "suite_count": len(listings[name]),
                            "case_count": sum(
                                len(cases_for_suite)
                                for cases_for_suite in listings[name].values()
                            ),
                        }
                        for name, features in CONFIGURATIONS.items()
                    },
                    "historical_cases_checked": len(cases),
                    "historical_cases_observed": len(observed_ids),
                    "current_inventory_cases": len(discovered_keys),
                    "current_inventory_extra_cases": extras,
                    "feature_mismatch_count": len(feature_mismatches),
                    "feature_mismatch_case_ids": feature_mismatches,
                    "case_observations": feature_observations,
                    "skipped_platform_cases": skipped_platform_cases,
                    "extra_cases_are_allowed": True,
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
    for case_id in feature_mismatches:
        observation = feature_observations[case_id]["observed"]
        derived = min(
            (len(item["features"]), item["features"])
            for item in observation
        )[1]
        errors.append(
            f"feature requirement differs for {case_id}: "
            f"recorded={feature_observations[case_id]['recorded_required_features']} "
            f"derived={sorted(_effective_features(set(derived)))}"
        )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--report",
        type=Path,
        default=Path("target/semantic-naming-discovery.json"),
    )
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    failures = verify_discovery(root, root / args.report)
    for failure in failures:
        print(failure)
    if not failures:
        print(f"Verified {len(json.loads((root / CROSSWALK).read_text(encoding='utf-8'))['static_declaration_inventory']['after']['cases'])} historical cases against Cargo/nextest discovery")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
