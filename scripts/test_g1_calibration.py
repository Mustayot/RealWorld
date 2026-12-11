"""Fixture-oracle regression controls, independent of a Rust build or live data."""

from copy import deepcopy
import json
from pathlib import Path
import tempfile
import unittest

from check_g1_calibration import ACTORS, export_packets, qualify, verify_observations
from check_g1_preflight import Incomplete


def schedule(witness=True):
    rows = [dict(actor=actor, event=f"example-{i}", act="WAIT", goal=actor,
                 destination=None, observed=set(), own_history=set()) for i, actor in enumerate(ACTORS * 4)]
    rows[0]["act"] = "MOVE"
    rows[5].update(act="COMMUNICATE", own_history={rows[0]["event"]})
    rows[10].update(act="MOVE", own_history={rows[5]["event"]}, destination="loc-commons")
    rows[4]["act"] = "COMMUNICATE"
    if witness:
        rows[6].update(act="COMMUNICATE", observed={rows[4]["event"]})
        rows[9].update(act="MOVE", observed={rows[6]["event"]})
        rows[14].update(act="COMMUNICATE", own_history={rows[9]["event"]})
    return rows


class CalibrationTests(unittest.TestCase):
    def test_matched_positive_and_idle_controls_not_interchangeable(self):
        qualify(schedule(), True)
        qualify(schedule(False), False)
        with self.assertRaisesRegex(Incomplete, "contrast"):
            qualify(schedule(False), True)
        with self.assertRaisesRegex(Incomplete, "contrast"):
            qualify(schedule(), False)

    def test_outcome_without_antecedent_or_own_goal_is_not_continuity(self):
        for index, delta in [(5, {"own_history": set()}), (10, {"destination": "loc-mirror"}),
                             (9, {"observed": set()}), (3, {"act": "MOVE"})]:
            with self.subTest(index=index), self.assertRaises(Incomplete):
                rows = schedule()
                rows[index].update(delta)
                qualify(rows, True)
        rows = schedule()
        for r in rows:
            r["goal"] = "shared placeholder"
        with self.assertRaisesRegex(Incomplete, "collapsed"):
            qualify(rows, True)

    def test_evidence_requires_preceding_receipt_and_exact_audience(self):
        fields = {"received_messages": [{"receipt": {"event_id": "parent", "event_digest": "digest", "receipt_id": "r"},
                                         "speaker_id": "npc-e", "text": "index", "channel": "speech"}],
                  "recent_action_results": []}
        p = {"seq": "2", "event_id": "parent", "event_digest": "digest", "visibility_receipt_observers": {"r": "npc-b"},
             "normalized_changes": [{"op": "utterance_record", "data": {"exact_text": "index", "channel": "speech",
                                     "speaker_ref": "npc-e", "listener_refs": ["npc-b"]}}]}
        receipts = {"r": {"observer_id": "npc-b", "source_event_ref": "parent", "permitted_payload": '{"claims":["index"]}'}}
        def read(parent, cutoff=3):
            return verify_observations(fields, "npc-b", {"seq": str(cutoff)}, {"parent": parent}, receipts)
        self.assertEqual(read(p), ({"parent"}, set()))
        with self.assertRaisesRegex(Incomplete, "ineligible"):
            read(p, 2)
        wrong = deepcopy(p)
        wrong["normalized_changes"][0]["data"]["listener_refs"] = ["npc-d"]
        with self.assertRaisesRegex(Incomplete, "did not deliver"):
            read(wrong)
        with self.assertRaisesRegex(Incomplete, "ineligible"):
            read(dict(p, visibility_receipt_observers={"r": "npc-d"}))

    def test_blinded_key_is_separate_and_never_replaces_existing_files(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            data = {"witness": {"npc-b": [{"opportunity": 1}]}}
            with self.assertRaises(Incomplete):
                export_packets(data, root / "assess", root / "assess" / "key")
            export_packets(data, root / "assess", root / "key")
            key = json.loads((root / "key").read_text())
            code, = key
            packet = json.loads((root / "assess" / f"{code}.json").read_text())
            self.assertNotIn("arm", packet)
            self.assertEqual(key[code], {"actor": "npc-b", "arm": "witness"})
            with self.assertRaises(Incomplete):
                export_packets(data, root / "assess2", root / "key")


if __name__ == "__main__":
    unittest.main()
