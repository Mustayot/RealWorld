import json
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

from check_managed_recovery import ADMISSION, INTEGRATION, LOCK_CASES, REQUIRED, verify


class ManagedRecoveryReports(unittest.TestCase):
    def fixture(self, platform="windows"):
        suites = {}
        root = ET.Element("testsuites")
        for target in (*sorted(INTEGRATION), "realworld"):
            binary = target if target == "realworld" else "realworld::" + target
            lib = target == "realworld"
            locks = LOCK_CASES | ({"reserved_digest_rejects_a_same_size_replacement"} if platform == "unix" else set())
            names = sorted(f"bundle_import::{platform}_reserved_lock_regressions::{name}" for name in locks) if lib else REQUIRED.get(target, ["ordinary"])
            suites[binary] = {"kind": "lib" if lib else "test", "binary-name": target,
                              "status": "listed", "testcases": {n: {"ignored": False} for n in names}}
            suite = ET.SubElement(root, "testsuite", name=binary)
            for name in names:
                ET.SubElement(suite, "testcase", name=name)
        return {"rust-suites": suites}, root

    def check(self, listing, root, platform="windows"):
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "junit.xml"
            ET.ElementTree(root).write(path)
            verify(json.dumps(listing), path, platform)

    def test_both_platform_contracts(self):
        for os in ("windows", "unix"):
            self.check(*self.fixture(os), platform=os)

    def test_contract_cases_cannot_disappear_from_both_sources(self):
        for target, names in REQUIRED.items():
            for name in names:
                for change in ("remove", "ignore"):
                    with self.subTest(target=target, case=name, change=change):
                        listing, root = self.fixture()
                        key = "realworld::" + target
                        cases = listing["rust-suites"][key]["testcases"]
                        suite = root.find(f"testsuite[@name='{key}']")
                        case = suite.find(f"testcase[@name='{name}']")
                        if change == "remove":
                            del cases[name]
                            suite.remove(case)
                        else:
                            cases[name]["ignored"] = True
                            ET.SubElement(case, "skipped")
                        with self.assertRaisesRegex(RuntimeError, "required fault case"):
                            self.check(listing, root)

    def test_false_green_shapes(self):
        for change in ("missing", "ignored", "failed", "wrong binary", "duplicate", "renamed everywhere", "unrun new case"):
            with self.subTest(change=change):
                listing, root = self.fixture()
                key = "realworld::" + ADMISSION
                suite = root.find(f"testsuite[@name='{key}']")
                name = REQUIRED[ADMISSION][0]
                case = suite.find(f"testcase[@name='{name}']")
                if change in ("missing", "wrong binary", "renamed everywhere"):
                    suite.remove(case)
                if change in ("ignored", "failed"):
                    ET.SubElement(case, "skipped" if change == "ignored" else "failure")
                elif change == "wrong binary":
                    root.find("testsuite[@name='realworld']").append(case)
                elif change == "duplicate":
                    suite.append(case)
                elif change == "renamed everywhere":
                    del listing["rust-suites"][key]["testcases"][name]
                elif change == "unrun new case":
                    listing["rust-suites"][key]["testcases"]["new"] = {"ignored": False}
                with self.assertRaises(RuntimeError):
                    self.check(listing, root)
