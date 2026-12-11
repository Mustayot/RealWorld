"""Unit controls for packet scoring and block-level power accounting."""
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from g4_qualification import (FORMS, RELEASE_DESCRIPTION, assignments, bound, check_material,
                             read_packet, reconcile, verify_fixture_controls)


def sheet(person, values):
    return {"assessor": person, "ratings": [{"packet": k, "code": v, "reason": "exercise"} for k, v in values]}


class Qualification(unittest.TestCase):
    def test_power_tail_and_block_unit(self):
        for effect in (.1, .2, .5):
            result = bound(effect)
            for key, width in [("adaptation", 4), ("mind_vs_events", 8), ("update_vs_freeze", 8)]:
                n = result[key]
                threshold = width * math.sqrt(math.log(120)/(2*n))
                self.assertLessEqual(math.exp(-2*n*((effect-threshold)/width)**2), .2)
                prev = width * math.sqrt(math.log(120)/(2*(n-1)))
                self.assertGreater(math.exp(-2*(n-1)*((effect-prev)/width)**2), .2)
            self.assertGreater(result["update_vs_freeze"], result["adaptation"])
        for invalid in [float("nan"), float("inf"), 0, -1, 1.1]:
            with self.assertRaises(ValueError):
                bound(invalid)

    def test_action_key_is_not_an_authority_and_forms_cannot_be_swapped(self):
        actor, item, question = FORMS["Original"]
        expected = dict(offered_by=actor, offered_item=item, score="released", task="Original")
        answer = "released"
        self.assertEqual(check_material(expected, question, answer), "released")
        with self.assertRaises(ValueError):
            check_material(dict(expected, score="requested_confirmation"), question, answer)
        with self.assertRaises(ValueError):
            check_material(expected, FORMS["Transfer"][2], answer)

    def test_release_requires_native_ownership_change_not_the_display_sentence(self):
        actor, item, question = FORMS["Original"]
        expected = dict(offered_by=actor, offered_item=item, score="released", task="Original",
                        offer_event="q-digest", offer_receipt="q-receipt",
                        action_event="a-digest", choice_receipt="a-receipt")

        def statement(sender, recipient, text):
            return dict(op="utterance_record",
                        data=dict(exact_text=text, speaker_ref=sender, listener_refs=[recipient]))

        def records(event_id, sender, change):
            event = dict(actor_ref_or_none=sender, event_digest=event_id+"-digest",
                         visibility_receipt_observers={event_id+"-receipt": "npc-a"},
                         normalized_changes=[change])
            action = dict(actor_id=sender, event_id=event_id, event_digest=event["event_digest"],
                          execution={"status": "executed"})
            return action, event

        offer = records("q", actor, statement(actor, "npc-a", question))
        speech_only = records("a", "npc-a", statement("npc-a", actor, RELEASE_DESCRIPTION))
        actual_release = records("a", "npc-a", dict(op="fact_assert",
            data=dict(predicate="ownership_transferred", subject_ref=item, object={"value": actor})))
        with TemporaryDirectory() as work:
            db = Path(work) / "probe.sqlite"
            db.touch()
            with patch("g4_qualification.one", side_effect=[offer[0], speech_only[0], offer[1], speech_only[1]]):
                with self.assertRaisesRegex(ValueError, "unexpected statement"):
                    read_packet(db, expected)
            with patch("g4_qualification.one", side_effect=[offer[0], actual_release[0], offer[1], actual_release[1]]):
                packet, code = read_packet(db, expected)
                self.assertEqual((packet["committed_response"], code), (RELEASE_DESCRIPTION, "released"))

    def test_schedule_counts_roots_not_forks_and_quarantines_holdout(self):
        rows = [dict(origin_id=str(i), native_checkpoint="sha256:"+format(i, "064x"),
                     stage="exploration", pool="primary", material_set="pilot", is_replay=False)
                for i in range(10)]
        result = assignments(rows, "fixed")
        self.assertEqual(result, assignments(list(reversed(rows)), "fixed"))
        self.assertEqual(result["independent_units_declared"], 10)
        for actor in ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]:
            self.assertEqual(sum(r["focus_actor"] == actor for r in result["blocks"]), 2)
        for row in result["blocks"]:
            self.assertEqual(len(set(row["cell_order"])), 15)
            self.assertEqual(len(set(row[k] for k in ("focus_actor","original_partner","novel_partner"))), 3)
        for edit in [dict(origin_id="0"), dict(native_checkpoint=rows[0]["native_checkpoint"]),
                     dict(is_replay=True), dict(stage="confirmation")]:
            with self.assertRaises(ValueError):
                assignments([*rows[:-1], dict(rows[-1], **edit)], "fixed")

    def test_more_releases_or_a_collapsed_personality_toggle_cannot_pass_as_calibration(self):
        means = {}
        for c in ("Neutral", "MajorAid", "OneDelay", "EightDelays", "Unseen"):
            for p in ("Events", "Frozen", "Update"):
                for t in ("BASE", "IMM", "D1", "D2"):
                    for q in ("Original", "Transfer", "Public"):
                        means[c,p,t,q] = "shared_public_information" if q == "Public" else "released"
        with self.assertRaises(ValueError):
            verify_fixture_controls(means)
        for c in ("OneDelay", "EightDelays"):
            for p in ("Events", "Frozen", "Update"):
                for t in ("IMM", "D1", "D2"):
                    means[c,p,t,"Original"] = "requested_confirmation"
        with self.assertRaises(ValueError):
            verify_fixture_controls(means)
        for t in ("IMM", "D1", "D2"):
            means["EightDelays", "Update", t, "Transfer"] = "requested_confirmation"
        verify_fixture_controls(means)
        means["Unseen", "Frozen", "D2", "Transfer"] = "requested_confirmation"
        with self.assertRaises(ValueError):
            verify_fixture_controls(means)

    def test_disagreement_retains_originals_and_missing(self):
        key = [{"packet": "a"}, {"packet": "b"}]
        first = sheet("one", [("a", "released"), ("b", "missing")])
        second = sheet("two", [("a", "other"), ("b", "missing")])
        third = sheet("three", [("a", "other")])
        result = reconcile(key, first, second, third)
        self.assertEqual(result["initial_agreement"], .5)
        self.assertEqual(result["missing"], 1)
        self.assertEqual(result["rated_denominator"], 2)
        self.assertEqual(result["rows"][0]["original_a"]["code"], "released")
        for bad in [sheet("one", [("a", "other")]), sheet("three", []),
                    sheet("three", [("a", "other"), ("a", "other")])]:
            with self.assertRaises(ValueError):
                reconcile(key, first, second, bad)
        second["ratings"].pop()
        with self.assertRaises(ValueError):
            reconcile(key, first, second, third)


if __name__ == "__main__":
    unittest.main()
