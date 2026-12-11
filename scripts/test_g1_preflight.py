"""Small schema controls; do not require Rust, historical evidence, or a provider."""

from copy import deepcopy
import unittest

from check_g1_preflight import READY, Incomplete, check_cut, check_outcome, check_product_actor


def move(slot, before_seq, rejected=False):
    actor, job = "npc-a", f"job-{slot}"
    event_id = f"event-{before_seq + 1}"
    digest = f"head-{before_seq + 1}"
    step_id = f"{job}-step-0"
    result = "rejected" if rejected else "executed"
    row = {
        "step_index": slot,
        "actor": actor,
        "job_id": job,
        "role_output_kind": "act",
        "authority_status": "authority_rejected" if rejected else "authority_accepted",
        "world_effect_applied": not rejected,
        "view": {"open_head": {"seq": before_seq, "head_digest": f"head-{before_seq}"}},
        "event": {"event_id": event_id, "event_digest": digest, "seq": before_seq + 1, "idempotent_replay": False},
        "execution": {
            "actor_id": actor, "event_digest": digest, "event_id": event_id, "intent_id": f"{job}-intent",
            "status": result,
            "intent": {"intent_id": f"{job}-intent", "steps": [{"step_id": step_id, "action": {"kind": "MOVE"}}]},
            "execution": {"status": result, "step_results": [{
                "step_id": step_id, "event_id": event_id, "status": "rejected" if rejected else "accepted",
                "reason_code": "INVALID_ROUTE" if rejected else "MOVE_APPLIED",
            }]},
        },
    }
    cursor = {
        "execution": deepcopy(row["execution"]), "open_seq": before_seq + 1,
        "open_head_digest": digest, "open_projection_digest": f"projection-{before_seq + 1}",
    }
    return row, cursor


class G1PreflightTests(unittest.TestCase):
    def test_distinct_moves_count_but_rejected_audit_event_does_not(self):
        ids, digests = set(), set()
        self.assertEqual(check_outcome(*move(0, 1), ids, digests), (1, 0, 0))
        self.assertEqual(check_outcome(*move(1, 2, rejected=True), ids, digests), (0, 1, 0))
        self.assertEqual(check_outcome(*move(5, 3), ids, digests), (1, 0, 0))

    def test_duplicate_claim_and_execution_mismatch_are_rejected(self):
        first, first_cursor = move(0, 1)
        later, later_cursor = move(5, 3)
        ids, digests = set(), set()
        check_outcome(first, first_cursor, ids, digests)
        duplicate = deepcopy(later)
        duplicate["event"] = first["event"]
        with self.assertRaisesRegex(Incomplete, "already claimed"):
            check_outcome(duplicate, later_cursor, ids, digests)
        with self.assertRaisesRegex(Incomplete, "next Open head"):
            check_outcome(duplicate, later_cursor, set(), set())
        later["execution"]["actor_id"] = "npc-b"
        with self.assertRaisesRegex(Incomplete, "execution differs"):
            check_outcome(later, later_cursor, ids, digests)

    def test_cold_recovery_requires_disposition_accounting_and_journal_agreement(self):
        summary = {"pilot_id": "synthetic-batch"}
        journal = [{"cut_point": "after_step_commit", "cut_step": 0}, {"cut_point": "none"}]
        valid = {"status": READY, "batch_id": "synthetic-batch", "reentered_from_new_process": True,
                 "unknown_send_stop": False, "retry_permitted": False, "external_requests": 0,
                 "real_model_calls": 0, "provider_send_duplicates": 0, "remaining_steps_not_attempted": 0,
                 "unique_provider_calls": 2, "cut_point": "after_step_commit", "cut_step": 0}
        check_cut(summary, journal, valid)
        for key, bad in (("status", "INCOMPLETE"), ("unknown_send_stop", True),
                         ("retry_permitted", True), ("external_requests", 1), ("cut_step", 1)):
            with self.subTest(key=key), self.assertRaises(Incomplete):
                check_cut(summary, journal, {**valid, key: bad})

    def test_idle_and_rejection_are_not_operation_failures(self):
        row = {"actor_id": "npc-a", "provider_mode": "OFFLINE_FIXTURE", "decision": {"kind": "idle"},
               "mind_update": {"actor_id": "npc-a", "status": "skipped", "reason": "no_receipt_backed_experience"}}
        check_product_actor(row)
        row.update(decision={"kind": "act"}, authority={"authority_status": "rejected"})
        check_product_actor(row)

    def test_failed_mind_step_and_exhausted_budget_cannot_pass_as_continuity(self):
        row = {"actor_id": "npc-a", "provider_mode": "OFFLINE_FIXTURE", "decision": {"kind": "act"}}
        for mind in ({"actor_id": "npc-a", "status": "failed"},
                     {"actor_id": "npc-a", "status": "skipped", "reason": "call_budget_exhausted"}):
            with self.subTest(mind=mind), self.assertRaises(Incomplete):
                check_product_actor({**row, "mind_update": mind})


if __name__ == "__main__":
    unittest.main()
