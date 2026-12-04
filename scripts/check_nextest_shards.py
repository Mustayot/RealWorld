"""Verify nextest shard outcomes against the unsplit test inventory."""

import argparse
from pathlib import Path

from compare_regression_runners import (
    expected_outcomes,
    junit_outcomes,
    nextest_inventory,
    require_equal,
)


def verify_shards(inventory_path, reports):
    inventory, identifiers = nextest_inventory(inventory_path.read_text(encoding="utf-8"))
    expected = expected_outcomes(inventory)
    observed = {}
    for report in reports:
        outcomes = junit_outcomes(report, identifiers)
        if "ok" not in outcomes.values():
            raise RuntimeError(f"no passed tests in {report}")
        for case, disposition in outcomes.items():
            if case in observed and (observed[case], disposition) != ("ignored", "ignored"):
                raise RuntimeError(f"duplicate shard execution: {case}")
            observed[case] = disposition
    require_equal(expected, observed, "nextest shard union")
    print(f"Verified {len(observed)} tests ({sum(outcome == 'ignored' for outcome in observed.values())} ignored)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=Path)
    parser.add_argument("reports", type=Path, nargs=2)
    args = parser.parse_args()
    verify_shards(args.inventory, args.reports)


if __name__ == "__main__":
    main()
