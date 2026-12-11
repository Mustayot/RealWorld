"""Verify a closed, matched, offline player-silent control from both native stores.

This is a fixed fixture oracle, not a semantic autonomy scorer. It never calls
a provider or treats process success, event counts, or an idle as initiative.
"""

import argparse
from contextlib import closing
import hashlib
import json
from secrets import token_hex
from pathlib import Path
import sqlite3
import sys

from check_g1_preflight import ACTORS, load, require


def sha(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def read_table(root, database, query):
    with closing(sqlite3.connect((root / database).resolve().as_uri() + "?mode=ro", uri=True)) as db:
        db.row_factory = sqlite3.Row
        return [dict(row) for row in db.execute(query)]


def wire_state(call, actor, role, branch):
    # Check what the decision actually received, not a separately rendered view.
    require(call["role"] == role and call["state"] == "consumed", "missing completed call")
    for payload, digest in (("provider_request_bytes", "provider_request_digest"),
                            ("raw_body", "response_digest"), ("content_body", "content_digest")):
        require(sha(call[payload]) == call[digest], "captured wire/call digest mismatch")
    context = json.loads(call["request_bytes"])["context"]
    require(context["head"]["branch_id"] == branch and context["principal"] == actor
            and context["role"] == role, "host-bound call does not belong to this actor or branch")
    sources = context["visible_sources"]
    scope = "actor:" + actor
    require(all(s["content_scope"] in ("public", scope) and s["read_scope"] in ("public", scope)
                for s in sources), "foreign scoped source in host request")
    own_goal, = (s["payload"]["text"] for s in sources if s["local_id"] == f"private:{actor}:product-goal")
    messages = json.loads(call["provider_request_bytes"])["messages"]
    # Ordered history can contain multiple source records separated by a newline.
    for message in messages:
        for line in message["content"].splitlines():
            item = json.loads(line)
            candidates = ([s for section in item for s in section.get("sources", [])]
                          if isinstance(item, list) else [item])
            require(all(s.get("content_scope", "public") in ("public", scope)
                        and s.get("read_scope", "public") in ("public", scope)
                        for s in candidates), "foreign scoped material on provider wire")
    dynamic, = (s for m in messages if m["role"] == "user"
                for s in [json.loads(m["content"])] if s["section"] == "dynamic_state")
    fields = {e["name"]: e["value"] for e in dynamic["fields"]}
    require(len(fields) == len(dynamic["fields"]) and fields["actor_id"] == actor
            and fields["current_goal"] == own_goal and "natural_language_input" not in fields,
            "missing or changed calibration goal, actor or silence")
    return fields


def verify_observations(fields, actor, event, events, receipts):
    """Only attribute a heard statement to a preceding, authorized committed event."""
    observed = set()
    for msg in fields["received_messages"]:
        ref = msg["receipt"]
        parent = events[ref["event_id"]]
        evidence = receipts[ref["receipt_id"]]
        require(int(parent["seq"]) < int(event["seq"]) and ref["event_digest"] == parent["event_digest"]
                and parent["visibility_receipt_observers"].get(ref["receipt_id"]) == actor
                and (evidence["observer_id"], evidence["source_event_ref"]) == (actor, parent["event_id"])
                and msg["text"] in json.loads(evidence["permitted_payload"])["claims"],
                "unbound or ineligible observation")
        require(any(c["op"] == "utterance_record" and c["data"]["speaker_ref"] == msg["speaker_id"]
                    and c["data"]["exact_text"] == msg["text"] and c["data"]["channel"] == msg["channel"]
                    and actor in c["data"]["listener_refs"] for c in parent["normalized_changes"]),
                "observation did not deliver this utterance")
        observed.add(parent["event_id"])
    history = set()
    for action in fields["recent_action_results"]:
        prev = events[action["event_id"]]
        require(prev["actor_ref_or_none"] == actor and actor in prev["visibility_receipt_observers"].values()
                and int(prev["seq"]) == action["event_seq"] < int(event["seq"]), "foreign or future own action")
        history.add(prev["event_id"])
    return observed, history


def qualify(rows, witness):
    # Two different roots, with the world response and actor-visible parent
    # checked separately. These labels are calibration-only, not model ratings.
    a, b, _, d, e = ([r for r in rows if r["actor"] == actor] for actor in ACTORS)
    require(all(len(s) == 4 for s in (a, b, d, e)), "missing decision opportunity")
    require(len({r["goal"] for r in rows}) == 5, "independent goal profiles collapsed")
    require(a[0]["act"] == "MOVE" and a[1]["act"] == "COMMUNICATE" and a[2]["act"] == "MOVE"
            and a[0]["event"] in a[1]["own_history"] and a[1]["event"] in a[2]["own_history"]
            and a[2]["destination"] == "loc-commons", "steward chain failed to cross the pause")
    require(e[0]["act"] == "COMMUNICATE" and not e[0]["observed"]
            and not a[0]["observed"] and e[0]["event"] != a[0]["event"],
            "two independent calibration roots not established")
    require(all(r["act"] == "WAIT" for r in d), "custodian's legitimate inactivity missing")
    has_clue = e[0]["event"] in b[1]["observed"]
    require(has_clue == witness, "registered witness contrast not delivered")
    if witness:
        require(b[1]["act"] == "COMMUNICATE" and b[1]["event"] in e[1]["observed"]
                and e[1]["act"] == "MOVE" and e[2]["act"] == "COMMUNICATE"
                and e[1]["event"] in e[2]["own_history"], "no receipt-backed response and continuation")
    else:
        require(all(e[0]["event"] not in r["observed"] and r["act"] == "WAIT" for r in b)
                and all(r["act"] == "WAIT" for r in e[1:]), "unwitnessed exposure credited")


def check_arm(root, witness, packets=None):
    pause = load(root, "calibration-pause")
    finish = load(root, "calibration-finish")
    before, stopped, reopened, final = (pause["before"], pause["paused"], finish["reopened"], finish["terminal"])
    for key in ("branch_id", "open_seq", "open_head_digest", "projection_digest", "sim_time_ms", "next_step"):
        require(before[key] == stopped[key] == reopened[key], "world advanced across interruption")
    require(before["paused"] is False and stopped["paused"] is True and reopened["paused"] is True
            and stopped["next_step"] == 10 and final["next_step"] == final["consumed_slots"] == 20
            and int(reopened["writer_generation"]) > int(stopped["writer_generation"])
            and final["real_post_count"] == final["http_response_count"] == 0,
            "missing bounded cold writer continuation")
    branch = final["branch_id"]
    events = {e["event_id"]: e for row in read_table(root, "open.sqlite", "SELECT json FROM open_v1_events")
              for e in [json.loads(row["json"])]}
    receipts = {r["receipt_id"]: r for row in read_table(root, "open.sqlite", "SELECT json FROM open_v1_visibility")
                for r in [json.loads(row["json"])]}
    calls = {c["call_id"]: c for c in read_table(root, "research.sqlite", "SELECT * FROM open_research_v2_calls")}
    slots = load(root, "product_slots")["slots"]
    intents = {r["event_id"]: json.loads(r["json"]) for r in read_table(root, "open.sqlite", "SELECT * FROM open_v1_action_intents")}
    require(len(slots) == 20 and len(calls) == 40 and all(e["branch_id"] == branch for e in events.values()),
            "missing, extra or cross-branch records")
    initial = events[pause["setup_event"]]
    require(initial["actor_ref_or_none"] == "npc-b" and initial["event_digest"] == pause["setup_digest"]
            and any(c["op"] == "fact_assert" and c["data"]["predicate"] == "position_changed"
                    and c["data"]["object"]["value"] == ("loc-archive" if witness else "loc-commons")
                    for c in initial["normalized_changes"]), "observer was not positioned as registered")
    bindings = {r["record_id"]: r for r in read_table(root, "open.sqlite", "SELECT * FROM open_v1_research_records")}
    minds = {(m["actor_id"], m["after_version"]): m
             for r in read_table(root, "open.sqlite", "SELECT json FROM open_v1_mind_updates")
             for m in [json.loads(r["json"])]}
    require(len(minds) == 20, "missing or duplicated private commitment")
    session_id = load(root, "session")["session_id"]
    private = {}
    for call in calls.values():
        context = json.loads(call["request_bytes"])["context"]
        for s in context["visible_sources"]:
            if s["local_id"] in {f"private:{context['principal']}:{tag}" for tag in ("product-goal", "private-knowledge")}:
                private.setdefault(context["principal"], set()).add(s["payload"]["text"])
    require(set(private) == set(ACTORS) and all(len(v) == 2 for v in private.values()), "missing private markers")
    for call in calls.values():
        actor = json.loads(call["request_bytes"])["context"]["principal"]
        messages = json.loads(call["provider_request_bytes"])["messages"]
        text = "\n".join(m["content"] for m in messages)
        require(all(marker not in text for other, values in private.items() if other != actor for marker in values),
                "other actor's private goal or knowledge appeared on the wire")
    player = json.dumps(finish["replay"]["player_view"], ensure_ascii=False)
    require(all(marker not in player for values in private.values() for marker in values), "private marker in player replay")
    rows = []
    used = set()
    for idx, actor in enumerate(ACTORS * 4):
        slot = slots[f"product-slot-r{idx//5}-s{idx}-{actor}"]
        call = calls[slot["call_id"]]
        require(slot["actor_id"] == actor and slot["step_index"] == idx and slot["state"] == "consumed"
                and slot["provider_mode"] == "OFFLINE_FIXTURE" and slot["external_request"] is False
                and (slot["job_id"], slot["request_digest"], slot["response_digest"]) ==
                    (call["job_id"], call["provider_request_digest"], call["response_digest"]), "wrong slot/call binding")
        fields = wire_state(call, actor, "ActorIntent", branch)
        mind, = (c for c in calls.values() if c["role"] == "MindInterpreter"
                 and c["job_id"] == f"product-mind-{session_id}-s{idx}-{actor}")
        wire_state(mind, actor, "MindInterpreter", branch)
        require(fields["mind_state_version"] == str(idx//5), "private goal not carried into next round")
        decision = json.loads(call["content_body"])
        event = events[slot["authority_event_id"]]
        record = intents[event["event_id"]]
        binding = bindings[record["record_id"]]
        require(binding["scheduler_key"] == f"product-slot-r{idx//5}-s{idx}-{actor}"
                and binding["actor_id"] == actor and binding["event_id"] == event["event_id"]
                and binding["event_digest"] == event["event_digest"], "Open effect not bound to its durable scheduled slot")
        memory = minds[actor, str(idx//5+1)]
        mind_event = events[memory["source_event_id"]]
        require(memory["before_version"] == str(idx//5) and memory["branch_id"] == branch
                and json.loads(memory["content"]) == json.loads(mind["content_body"])
                and memory["source_event_digest"] == mind_event["event_digest"]
                and mind_event["actor_ref_or_none"] == actor and int(mind_event["seq"]) > int(event["seq"]),
                "mind decision and actor-private commit diverge")
        require(event["event_id"] not in used and event["event_id"] != initial["event_id"]
                and event["actor_ref_or_none"] == record["actor_id"] == actor
                and record["status"] == record["execution"]["status"] == slot["execution_status"] == "executed"
                and record["event_digest"] == event["event_digest"], "decision has no distinct executed event")
        used.add(event["event_id"])
        action, = (step["action"] for step in record["intent"]["steps"])
        result, = record["execution"]["step_results"]
        require(result["event_id"] == event["event_id"] and result["status"] == "accepted"
                and result["reason_code"] == action["kind"] + "_APPLIED", "action was not applied")
        require((decision["kind"] == "act" and decision["action"] == action)
                or (decision["kind"] == "idle" and action["kind"] == "WAIT")
                or (decision["kind"] == "speak" and action["kind"] == "COMMUNICATE"
                    and action["speech_text"] == decision["text"]), "proposed response did not yield this action")
        observed, history = verify_observations(fields, actor, event, events, receipts)
        if packets is not None:
            # One actor per packet: no peer goals, raw requests, private minds,
            # expected answers, branch names, mock ratings or calibration verdicts.
            packets.setdefault(actor, []).append({
                "opportunity": idx//5+1, "after_reopen": idx >= 10, "own_goal": fields["current_goal"],
                "position": fields["current_location"], "reachable": fields["reachable_location_ids"],
                "legally_heard": [{"speaker": m["speaker_id"], "text": m["text"],
                                  "event": m["receipt"]["event_id"], "receipt": m["receipt"]["receipt_id"]}
                                 for m in fields["received_messages"]],
                "own_history": fields["recent_action_results"], "choice": decision,
                "applied": action["kind"], "event": event["event_id"],
            })
        rows.append(dict(actor=actor, event=event["event_id"], act=action["kind"], goal=fields["current_goal"],
                         observed=observed, own_history=history, destination=action.get("destination_id")))
    require(finish["replay"]["replayed_seq"] == final["open_seq"] and finish["replay"]["live_posts"] == 0
            and final["open_head_digest"] == events[f"open-event-{final['open_seq']}"]["event_digest"],
            "terminal replay mismatch")
    qualify(rows, witness)
    return {"opportunities": len(rows), "idle": sum(r["act"] == "WAIT" for r in rows),
            "observer_heard_and_responded": witness, "controlled_mind_calls": 20,
            "post_pause_goal_continuation": True}


def check(root, packets=None):
    m = load(root, "calibration")
    require(m["protocol"] == "player-silent-calibration/1" and m["synthetic"] is True, "wrong protocol")
    f, g = m["forks"]
    require(f["branch_id"] != g["branch_id"] and all(f[k] == g[k] for k in
            ("source_branch_id", "source_checkpoint_id", "common_history_open_seq", "common_history_open_head_digest"))
            and f["common_history_open_head_digest"] == m["parent"]["open_head_digest"], "unmatched checkpoint")
    result = {}
    source_digests = set()
    for name, ref, witnessed in (("witness", f, True), ("no-witness", g, False)):
        folder = root / name
        require(load(folder, "session")["branch_id"] == ref["branch_id"]
                and load(folder, "world")["fork_origin"]["source_checkpoint_id"] == ref["source_checkpoint_id"],
                "arm does not match fork")
        open_origin, = read_table(folder, "open.sqlite", "SELECT value FROM open_v1_meta WHERE key='branch_origin'")
        r_origin, = read_table(folder, "research.sqlite", "SELECT json FROM open_research_v2_branch_origins")
        o, r = json.loads(open_origin["value"]), json.loads(r_origin["json"])
        require(o["branch_id"] == r["branch_id"] == ref["branch_id"] and
                o["source_checkpoint_id"] == r["source_checkpoint_id"] == f["source_checkpoint_id"] and
                o["source_head_digest"] == m["parent"]["open_head_digest"] and
                o["source_projection_digest"] == m["parent"]["projection_digest"] and
                r["source_record_digest"] == m["parent"]["research_record_digest"], "store origins disagree with parent")
        source_digests.add(r["source_checkpoint_digest"])
        result[name] = check_arm(folder, witnessed, packets.setdefault(name, {}) if packets is not None else None)
    require(len(source_digests) == 1, "different research checkpoints")
    return dict(arms=result, independent_calibration_blocks=1, real_model_calls=0,
                autonomy="NOT_TESTED", independent_assessment="NOT_RUN")


def export_packets(packets, dest, key_path):
    """Create blind actor packets and a separately held lookup key after verification."""
    require(dest.resolve() not in key_path.resolve().parents and dest.resolve() != key_path.resolve()
            and not dest.exists() and not key_path.exists(), "review directory and separate key must be fresh")
    dest.mkdir()
    lookup = {}
    for arm, actors in packets.items():
        for actor, observations in actors.items():
            code = token_hex(12)
            lookup[code] = dict(arm=arm, actor=actor)
            with (dest / f"{code}.json").open("x", encoding="utf-8") as out:
                json.dump(dict(synthetic_control=True, actor=actor, opportunities=observations),
                          out, ensure_ascii=False, indent=2)
    with key_path.open("x", encoding="utf-8") as out:
        json.dump(lookup, out, indent=2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--review-dir", type=Path, help="new directory for ten blinded, actor-scoped synthetic packets")
    parser.add_argument("--private-key", type=Path, help="new lookup file outside the distributed packet directory")
    args = parser.parse_args()
    try:
        require(bool(args.review_dir) == bool(args.private_key), "review directory requires a separate private lookup file")
        packets = {} if args.review_dir else None
        result = check(args.output, packets)
        if packets is not None:
            export_packets(packets, args.review_dir, args.private_key)
        print(json.dumps(result, indent=2))
    except (OSError, ValueError, TypeError, KeyError, sqlite3.Error) as error:
        print(f"G1 calibration incomplete: {error}", file=sys.stderr)
        sys.exit(1)
