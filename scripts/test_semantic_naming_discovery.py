"""Regression tests for exact nextest identity and feature visibility."""

import unittest

from verify_semantic_naming_discovery import (
    CONFIGURATIONS, _compare, _evaluate_discovery, _expected_configurations, _test_name,
)


class SemanticNamingDiscoveryTests(unittest.TestCase):
    def setUp(self):
        self.case = {
            "target": "lib", "path": "src/example.rs", "module": "tests",
            "name": "case", "ignored": False, "required_features": [],
        }
        self.targets = {"lib": {"package": "realworld"}}

    def listings(self, configurations, name="example::tests::case", ignored=False):
        return {
            key: {"lib::realworld": {name: ignored}} if key in configurations else {}
            for key in CONFIGURATIONS
        }

    def compare(self, listings, platform="linux", cases=None):
        return _compare(
            [self.case] if cases is None else cases,
            self.targets,
            listings,
            platform,
        )

    def test_feature_implication_and_supported_research_context(self):
        for required in (["research-pilot"], ["research-pilot", "offline-admission"]):
            self.case["required_features"] = required
            self.assertEqual(_expected_configurations(self.case, "linux"), {"research"})
            self.assertEqual(self.compare(self.listings({"research"}))[0], [])
        self.case["required_features"] = ["live-model"]
        self.assertEqual(
            _expected_configurations(self.case, "linux"), {"live-model", "research"}
        )

    def test_missing_and_unexpected_configurations_fail(self):
        self.case["required_features"] = ["fault-injection"]
        errors, report = self.compare(self.listings({"default", "fault-injection"}))
        self.assertTrue(errors)
        self.assertEqual(report["feature_mismatch_count"], 1)
        self.assertTrue(self.compare(self.listings(set()))[0])
        self.case["required_features"] = []
        self.assertTrue(self.compare(self.listings({"default"}))[0])

    def test_negative_feature_and_platform_gates(self):
        self.case["excluded_features"] = ["live-model"]
        expected = {"default", "offline-admission", "fault-injection", "test-authority"}
        self.assertEqual(self.compare(self.listings(expected))[0], [])
        self.case["platform"] = "windows"
        self.assertEqual(self.compare(self.listings(set()))[0], [])
        self.assertTrue(self.compare(self.listings(expected))[0])
        self.assertEqual(self.compare(self.listings(expected), "windows")[0], [])

    def test_exact_identity_ignored_and_extra_cases(self):
        all_configs = set(CONFIGURATIONS)
        self.assertTrue(self.compare(self.listings(all_configs, "other::tests::case"))[0])
        self.assertTrue(self.compare(self.listings(all_configs, ignored=True))[0])
        listings = self.listings(all_configs)
        for listing in listings.values():
            listing["lib::realworld"]["example::tests::new_case"] = False
        errors, report = self.compare(listings)
        self.assertTrue(errors)
        self.assertEqual(report["current_inventory_extra_cases"], 1)
        self.assertTrue(self.compare(listings, cases=[self.case, self.case])[0])

    def test_evolved_tree_does_not_freeze_historical_test_identities(self):
        listings = self.listings(set(CONFIGURATIONS), "moved::tests::replacement", ignored=True)
        listings["default"] = {}
        # Source evolution may remove a Cargo target entirely as well as rename,
        # retire or reconfigure a case. It must not consult the old target map.
        self.case["target"] = "removed-target"
        errors, report = _evaluate_discovery(
            [self.case], {}, listings, "linux", ["src/example.rs"],
        )
        self.assertEqual(errors, [])
        self.assertEqual(report["historical_comparison"], "not_applicable_evolved_tree")
        self.assertEqual(report["historical_cases_checked"], 0)
        self.assertEqual(report["current_inventory_cases"], 1)
        self.assertFalse(report["snapshot_strict"])

    def test_unchanged_tree_keeps_exact_snapshot_gate(self):
        for listings in (
            self.listings(set()),
            self.listings(set(CONFIGURATIONS), "moved::tests::replacement"),
            self.listings(set(CONFIGURATIONS), ignored=True),
        ):
            errors, report = _evaluate_discovery(
                [self.case], self.targets, listings, "linux", [],
            )
            self.assertTrue(errors)
            self.assertEqual(report["historical_comparison"], "performed")
            self.assertTrue(report["snapshot_strict"])
        errors, _ = _evaluate_discovery(
            [self.case], self.targets, self.listings(set(CONFIGURATIONS)), "linux", [],
        )
        self.assertEqual(errors, [])

    def test_explicit_identity_for_path_modules(self):
        self.case["nextest_name"] = "parent::renamed::tests::case"
        self.assertEqual(_test_name(self.case), "parent::renamed::tests::case")
        self.assertEqual(
            self.compare(self.listings(set(CONFIGURATIONS), _test_name(self.case)))[0], []
        )


if __name__ == "__main__":
    unittest.main()
