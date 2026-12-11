"""Check both synthetic G1 controls without provider access or evidence writes."""

import argparse
import json
from pathlib import Path
import sys


ACTORS = tuple(f"npc-{letter}" for letter in "abcde")
LOCATIONS = {"loc-archive", "loc-mirror", "loc-commons"}
READY = "OFFLINE_MULTINPC_VERTICAL_SLICE_READY"


class Incomplete(ValueError):
    """The supplied control is not a complete, internally consistent offline run."""


def require(condition, message):
    if not condition:
        raise Incomplete(message)


def load(root, name):
    return json.loads((root / f"{name}.json").read_text(encoding="utf-8"))


def check_outcome(row, cursor, seen_ids, seen_digests):
    """Return counts for one host-bound outcome in the historical MOVE fixture."""
    i = row["step_index"]
    before = row["view"]["open_head"]
    after = cursor["open_seq"], cursor["open_head_digest"], cursor["open_projection_digest"]
    require(cursor["execution"] == row["execution"], f"slot {i}: execution differs from durable cursor")
    effect = row["world_effect_applied"]
    require(type(effect) is bool, f"slot {i}: invalid effect flag")
    if row["authority_status"] == "non_action":
        require(row["role_output_kind"] in {"idle", "speak", "clarify"}
                and row["event"] is None and row["execution"] is None and not effect
                and after == (before["seq"], before["head_digest"], before["projection_digest"]),
                f"slot {i}: non-action must not advance Open history")
        return 0, 0, int(row["role_output_kind"] == "idle")

    event, record = row["event"], row["execution"]
    require(row["role_output_kind"] == "act" and isinstance(event, dict) and isinstance(record, dict),
            f"slot {i}: missing bound action, event or execution")
    event_id, digest = event["event_id"], event["event_digest"]
    require(event_id and digest and event_id not in seen_ids and digest not in seen_digests
            and event["idempotent_replay"] is False,
            f"slot {i}: already claimed or nonfresh Open event")
    require((event["seq"], digest) == after[:2] and event["seq"] == before["seq"] + 1
            and digest != before["head_digest"], f"slot {i}: event is not the cursor's next Open head")
    require((record["event_id"], record["event_digest"], record["actor_id"]) == (event_id, digest, row["actor"])
            and record["intent_id"] == record["intent"]["intent_id"] == f"{row['job_id']}-intent",
            f"slot {i}: event not bound to the executing actor, job and cursor")
    result = record["execution"]
    steps, planned = result["step_results"], record["intent"]["steps"]
    require(len(steps) == len(planned) == 1 and planned[0]["action"]["kind"] == "MOVE"
            and steps[0]["step_id"] == planned[0]["step_id"] == f"{row['job_id']}-step-0"
            and steps[0]["event_id"] == event_id, f"slot {i}: MOVE result is not bound to its action")
    step = steps[0]
    if row["authority_status"] == "authority_accepted":
        require(record["status"] == result["status"] == "executed" and step["status"] == "accepted"
                and step["reason_code"] == "MOVE_APPLIED" and effect,
                f"slot {i}: accepted audit entry does not prove an applied MOVE")
    else:
        require(row["authority_status"] == "authority_rejected"
                and record["status"] == result["status"] == step["status"] == "rejected"
                and step["reason_code"] != "MOVE_APPLIED" and not effect,
                f"slot {i}: rejected audit entry must not count as a world effect")
    seen_ids.add(event_id)
    seen_digests.add(digest)
    return int(effect), int(not effect), 0


def check_cut(summary, journal, cut):
    """Validate successful recovery of the documented committed-step cut."""
    step = cut["cut_step"]
    require(cut["status"] == READY and cut["batch_id"] == summary["pilot_id"]
            and cut["reentered_from_new_process"] is True and cut["unknown_send_stop"] is False
            and cut["retry_permitted"] is False and cut["external_requests"] == cut["real_model_calls"] == 0
            and cut["provider_send_duplicates"] == cut["remaining_steps_not_attempted"] == 0
            and cut["unique_provider_calls"] == len(journal), "cold recovery did not finish cleanly")
    require(cut["cut_point"] == "after_step_commit" and type(step) is int and 0 <= step < len(journal) - 1
            and all((r["cut_point"], r["cut_step"]) == (cut["cut_point"], step)
                    for r in journal[:step + 1])
            and all(r["cut_point"] == "none" for r in journal[step + 1:]),
            "declared cold cut does not match the interrupted journal prefix")


def check(root):
    summary = load(root, "G1_MULTINPC_OFFLINE_SUMMARY")
    trace = load(root, "step_trace")
    journal = load(root, "step_journal")
    shapes = load(root, "request_shapes")
    visibility = load(root, "private_visibility_matrix")
    replay = load(root, "replay_checks")
    canary = load(root, "canary_failure")
    require(all(isinstance(rows, list) and len(rows) == 10
                for rows in (trace, journal, shapes, visibility)), "expected ten rows in each slot record")
    require(summary["status"] == READY
            and tuple(summary["npc_ids"]) == ACTORS and set(summary["location_ids"]) == LOCATIONS
            and len(summary["location_ids"]) == 3 and summary["ticks"] == 2,
            "unexpected fixture or schedule")
    require(all(summary[key] == 10 for key in ("step_count", "provider_calls", "durable_cursor_next_step"))
            and summary["pause_reopen_resume"] is True, "incomplete cursor or pause")
    require(summary["external_requests"] == summary["real_model_calls"] == 0
            and summary["live_post_attempted"] is False, "not an offline control")
    require(all(replay[key] is True for key in ("open_replay_ok", "research_replay_ok"))
            and all(summary[key] is True for key in ("event_chain_replay_ok", "research_chain_replay_ok")),
            "both replays must agree")
    require(canary == summary["canary_failure_stop"] and canary["error"] == "INVALID_SCHEMA"
            and canary["attempted_steps"] == 1 and canary["remaining_steps_not_attempted"] == 9
            and canary["retry_permitted"] is False
            and canary["external_requests"] == canary["real_model_calls"] == 0, "canary did not stop")

    require(type(summary["reentered_from_new_process"]) is bool, "invalid reentry indication")
    cut = load(root, "cold_recovery") if summary["reentered_from_new_process"] else None
    if cut is not None:
        check_cut(summary, journal, cut)
    else:
        require(all(r["cut_point"] == "none" for r in journal), "unaccounted cut in fresh run")
    call_ids = set()
    event_ids, event_digests = set(), set()
    job_ids = set()
    previous_open_head = None
    effects = rejected = idle = 0
    for i, (row, checkpoint, shape, scopes) in enumerate(zip(trace, journal, shapes, visibility)):
        actor, tick = ACTORS[i % len(ACTORS)], f"tick-{i // len(ACTORS)}"
        require(all(r["actor"] == actor and r["tick"] == tick for r in (row, checkpoint, shape, scopes))
                and row["step_index"] == checkpoint["step_index"] == shape["step"] == scopes["step"] == i,
                f"slot {i}: actor/tick mismatch")
        require(row["call_id"] and row["call_id"] not in call_ids and row["job_id"]
                and row["job_id"] not in job_ids, f"slot {i}: missing or duplicate host identity")
        call_ids.add(row["call_id"])
        job_ids.add(row["job_id"])
        cursor = checkpoint["cursor_payload"]
        before = row["view"]["open_head"]
        require(row["view"]["actor"] == actor and row["view"]["tick"] == tick
                and checkpoint["view"] == row["view"] and row["view_digest"] == row["view"]["view_digest"],
                f"slot {i}: view is not bound to the acting slot")
        if previous_open_head is not None:
            require((before["seq"], before["head_digest"], before["projection_digest"]) == previous_open_head,
                    f"slot {i}: discontinuous Open history")
        previous_open_head = (cursor["open_seq"], cursor["open_head_digest"], cursor["open_projection_digest"])
        require(checkpoint["phase"] == "cursor_committed" and checkpoint["trace_entry"] == row
                and all(cursor[k] == row[k] for k in ("actor", "call_id", "job_id", "step_index",
                                                       "authority_status", "world_effect_applied"))
                and cursor["tick"] == tick and cursor["actor_index"] == i % len(ACTORS)
                and cursor["status"] == "committed" and cursor["event"] == "step"
                and row["call_state_after_commit"] == "consumed", f"slot {i}: incomplete durable decision")
        require(row["request_digest"] == checkpoint["request_digest"] == shape["research_request_digest"]
                and row["provider_request_digest"] == checkpoint["provider_request_digest"]
                == shape["provider_request_digest"], f"slot {i}: request binding mismatch")
        # A committed-cut shape may be the pre-send snapshot. Its completed
        # trace and journal still record the outcome; do not infer zero calls
        # from absent outbound-accounting fields in that early snapshot.
        require(row["external_request"] is False and row["real_model_call"] is False
                and row["provider_binary"] == "controlled-offline-spy" and shape["external_request"] is False
                and row["retry"] == row["redirect"] == 0, f"slot {i}: not the offline single-attempt control")
        if cut and cut["cut_point"] == "after_step_commit" and cut["cut_step"] == i:
            require(shape.get("real_model_call", False) is False
                    and shape.get("provider_mode", row["provider_binary"]) == row["provider_binary"],
                    f"slot {i}: interrupted shape contradicts the committed outcome")
        else:
            require(shape["real_model_call"] is False and shape["provider_mode"] == row["provider_binary"],
                    f"slot {i}: inconsistent provider accounting")
        require(scopes["request"] == row["visible_sources"] and scopes["provider"] == row["provider_visible_sources"],
                f"slot {i}: mismatched visibility artifacts")
        for view in (scopes["request"], scopes["provider"]):
            private_ids = [v for v in view["visible_source_ids"] if v.startswith("private:")]
            require(private_ids == [f"private:{actor}:sealed-secret"] and view["own_sentinel_ok"] is True
                    and view["foreign_private_ids"] == view["foreign_sentinel_leaks"] == []
                    and view["private_source_violations"] == 0, f"slot {i}: private scope mismatch")
        applied, refused, silent = check_outcome(row, cursor, event_ids, event_digests)
        effects += applied
        rejected += refused
        idle += silent

    require(effects and rejected and idle, "missing positive effect, rejected action or idle control")
    require(trace[1]["view"]["prior_consequence_visible"] is True
            and trace[1]["causal_decision"]["used_authoritative_prior_effect"] is True,
            "synthetic prior-effect observation absent")
    before = trace[4]["research_head_before"]
    after = trace[5]["research_head_before"]
    require(int(after["run_epoch"]) > int(before["run_epoch"])
            and int(after["writer_generation"]) > int(before["writer_generation"]),
            "no epoch or writer-generation advance across the pause")
    last = journal[-1]["cursor_payload"]
    require(last["open_head_digest"] == replay["open_head_digest"]
            and last["open_seq"] == replay["open_projection_seq"]
            and replay["research_head"]["world_id"] == summary["world_id"]
            and replay["research_head"]["branch_id"] == summary["branch_id"],
            "terminal replay and cursor do not describe the same world")
    return f"10 synthetic slots; {effects} applied effects, {rejected} rejected, {idle} idle; autonomy NOT_TESTED"


def check_product_actor(actor):
    # A rejected action or idle may still be an eligible decision. An
    # operation failure or exhausted budget is not evidence of continuity.
    name = actor["actor_id"]
    require(actor["provider_mode"] == "OFFLINE_FIXTURE"
            and actor["decision"]["kind"] in {"act", "idle", "speak", "clarify", "open_proposal"}
            and "error" not in actor, f"{name}: missing offline decision outcome")
    mind = actor["mind_update"]
    require(mind.get("actor_id") == name and "error" not in mind,
            f"{name}: missing or failed mind update")
    if mind["status"] == "committed":
        require(mind["provider_mode"] == "OFFLINE_FIXTURE" and mind["real_model_call"] is False
                and mind["authority"] == "Accepted" and mind["mind_state"]["actor_id"] == name
                and mind["mind_state"]["after_version"] == actor["mind_state_version"],
                f"{name}: mind update is not a committed offline result")
    else:
        require(mind["status"] == "skipped" and mind["reason"] == "no_receipt_backed_experience",
                f"{name}: mind step failed, was incomplete, or ran out of budget")


def check_product(root, replay_path):
    """Verify the separate four-round offline product rehearsal in the protocol."""
    sequence = []
    pending = None
    for line in (root / "transcript.jsonl").read_text(encoding="utf-8").splitlines():
        row = json.loads(line)
        if row["kind"] == "input":
            require(pending is None, "product input lacks its preceding reply")
            pending = row["text"].strip()
        elif row["kind"] == "output" and pending is not None:
            sequence.append((pending, json.loads(row["text"])))
            pending = None
    expect = ("/status /wait /wait /status /pause /status /quit "
              "/status /resume /wait /wait /status /quit").split()
    require([cmd for cmd, _ in sequence] == expect and pending is None,
            "unexpected product control sequence: requires a fresh session and no player action")
    outputs = [value for _, value in sequence]
    for round_number, i in enumerate((1, 2, 9, 10)):
        result = outputs[i]
        require(result["round"] == round_number and result["mode"] == "OFFLINE_FIXTURE"
                and result["real_post_count"] == result["http_response_count"] == 0
                and result["actors_stepped"] == len(ACTORS)
                and tuple(a["actor_id"] for a in result["actor_outcomes"]) == ACTORS,
                f"product round {round_number}: not five offline decision outcomes")
        for actor in result["actor_outcomes"]:
            check_product_actor(actor)
    before, paused, reopened, final = (outputs[i] for i in (3, 5, 7, 11))
    require(before["paused"] is False and paused["paused"] is True and reopened["paused"] is True
            and final["paused"] is False and outputs[4]["status"] == "paused",
            "product session failed pause/reopen/resume")
    require(all((r["next_step"], r["open_seq"], r["open_head_digest"]) ==
                (10, before["open_seq"], before["open_head_digest"]) for r in (before, paused, reopened))
            and outputs[0]["next_step"] == 0 and final["next_step"] == final["consumed_slots"] == 20,
            "unaccounted slot or world change across the stopped interval")
    require(final["open_seq"] > before["open_seq"] > outputs[0]["open_seq"]
            and final["real_post_count"] == final["http_response_count"] == 0, "no offline world progress")
    replay = json.loads(replay_path.read_text(encoding="utf-8"))
    require(replay["mode"] == "REPLAY" and replay["live_posts"] == 0
            and (replay["world_id"], replay["branch_id"], replay["replayed_seq"]) ==
                (final["world_id"], final["branch_id"], final["open_seq"])
            and replay["player_view"] == outputs[10]["player_view"], "product replay mismatch")
    return "20 synthetic product decisions; paused world and cursor unchanged; replay matched; autonomy NOT_TESTED"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="fresh offline vertical-slice output directory")
    parser.add_argument("--product-replay", type=Path, help="check the product session instead, with its replay JSON")
    args = parser.parse_args()
    try:
        print(check_product(args.output, args.product_replay) if args.product_replay else check(args.output))
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as exc:
        print(f"G1 preflight incomplete: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
