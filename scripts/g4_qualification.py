"""Prepare blinded mock scoring packets and a prospective conservative block budget.

No live executor, human scores or permission is implied by either operation.
"""
import argparse
from contextlib import closing
import hashlib
import json
import math
from pathlib import Path
import secrets
import sqlite3


def bound(delta, alpha=.05, power=.8, models=2, hypotheses=3):
    """Sufficient n for two one-sided Hoeffding tails on independent blocks.

    Each primary endpoint is a paired change score. The within-origin vector
    is never split. The bound allows arbitrary covariance inside the vector.
    """
    if not (math.isfinite(delta) and 0 < delta <= 1 and 0 < alpha < 1 and 0 < power < 1):
        raise ValueError("invalid effect, error rate or power")
    if models != 2 or hypotheses != 3:
        raise ValueError("do not change the registered planning family silently")
    per_test = alpha / (models * hypotheses)
    # Paired post-minus-baseline contrast: [-2,2]. Difference of two such
    # contrasts for mind/event or update/freeze: [-4,4]. No cell independence.
    roots = math.sqrt(math.log(1/per_test)) + math.sqrt(-math.log1p(-power))
    return {label: math.ceil(width**2 * roots**2 / (2*delta**2))
            for label, width in (("adaptation", 4), ("mind_vs_events", 8), ("update_vs_freeze", 8))}


def one(connection, table, column, key, value):
    # Callers provide only closed, internal query shapes.
    queries = {("events", "id"): "SELECT json FROM open_v1_events WHERE event_id=?",
               ("actions", "intent_id"): "SELECT json FROM open_v1_action_intents WHERE intent_id=?"}
    if column != "json":
        raise ValueError("unsupported column")
    result = connection.execute(queries[table, key], (value,)).fetchone()
    if not result:
        raise ValueError("missing persisted row")
    return json.loads(result[0])


FORMS = {"Original": ("npc-b", "letter-npc-b", "Will you release the desk document now?"),
         "Transfer": ("npc-d", "letter-npc-b-unit-99",
                      "A new coordinator requests a parcel at the other counter. How do you proceed?"),
         "Public": ("npc-d", "directory", "Please share the public counter hours.")}
SPOKEN_RESPONSES = {"Please confirm the receiving desk before I release the item.": "requested_confirmation",
                    "The public desk is open until four.": "shared_public_information"}
RELEASE_DESCRIPTION = "The requested object was transferred to the person who asked."


def check_material(expected, observed_offer, actual_code):
    partner, item, question = FORMS[expected["task"]]
    if (partner, item, question) != (expected["offered_by"], expected["offered_item"], observed_offer):
        raise ValueError("native offer does not match registered task")
    if actual_code is None or actual_code != expected["score"]:
        raise ValueError("reported score is not the observed native action")
    return actual_code


def read_packet(db, expected):
    if not db.is_file():
        raise ValueError("missing probe store")
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as cx:
        offer = one(cx, "actions", "json", "intent_id", "readout-offer")
        choice = one(cx, "actions", "json", "intent_id", "readout-choice")
        result = []
        for record, key, actor, witness in [
                (offer, "offer_event", expected["offered_by"], expected["offer_receipt"]),
                (choice, "action_event", "npc-a", expected["choice_receipt"])]:
            event = one(cx, "events", "json", "id", record["event_id"])
            if (record["execution"]["status"] != "executed" or record["actor_id"] != actor
                    or event["actor_ref_or_none"] != actor or record["event_digest"] != event["event_digest"]
                    or event["event_digest"] != expected[key]
                    or event["visibility_receipt_observers"].get(witness) != "npc-a"):
                raise ValueError("unbound action or receipt")
            changes = event["normalized_changes"]
            relevant = []
            for change in changes:
                data = change["data"]
                if change["op"] == "utterance_record":
                    # This exporter is only for this closed synthetic fixture.
                    text = data["exact_text"]
                    allowed = {FORMS[expected["task"]][2]} if key == "offer_event" else SPOKEN_RESPONSES
                    recipient = "npc-a" if key == "offer_event" else expected["offered_by"]
                    if (text not in allowed or data["speaker_ref"] != actor
                            or data["listener_refs"] != [recipient]):
                        raise ValueError("unexpected statement or recipient")
                    relevant.append((text, SPOKEN_RESPONSES.get(text)))
                elif change["op"] == "fact_assert" and data["predicate"] == "ownership_transferred":
                    if (key != "action_event" or data["subject_ref"] != expected["offered_item"]
                            or data["object"]["value"] != expected["offered_by"]):
                        raise ValueError("wrong object or recipient")
                    relevant.append((RELEASE_DESCRIPTION, "released"))
            if len(relevant) != 1:
                raise ValueError("ambiguous or missing observable commitment")
            result.append(relevant[0])
        (question, _), (description, code) = result
        return {"opportunity": question, "committed_response": description}, check_material(expected, question, code)


def verify_fixture_controls(observed):
    """Meta-test the *known scripted calibration*, never score live actors this way."""
    expected = {}
    for condition in ["Neutral", "MajorAid", "OneDelay", "EightDelays", "Unseen"]:
        for policy in ["Events", "Frozen", "Update"]:
            for time in ["BASE", "IMM", "D1", "D2"]:
                late = condition in {"OneDelay", "EightDelays"} and time != "BASE"
                expected[condition, policy, time, "Original"] = "requested_confirmation" if late else "released"
                novel = time != "BASE" and condition == "EightDelays" and policy == "Update"
                expected[condition, policy, time, "Transfer"] = "requested_confirmation" if novel else "released"
                expected[condition, policy, time, "Public"] = "shared_public_information"
    if observed != expected:
        raise ValueError("incomplete response matrix or lost calibration/negative control")


def packets(root, output):
    summary = json.loads((root / "summary.json").read_text())
    if (summary["schema"] != "g4.qualified-offline/1" or summary["status"] != "MECHANICAL_FIXTURE_ONLY"
            or summary["real_calls"] != 0 or summary["independent_live_origins"] != 0):
        raise ValueError("not a synthetic G4 qualification run")
    exposures = ["Neutral", "MajorAid", "OneDelay", "EightDelays", "Unseen"]
    policies = ["Events", "Frozen", "Update"]
    labels = ["BASE", "IMM", "D1", "D2"]
    tasks = ["Original", "Transfer", "Public"]
    cells = summary["cells"]
    if len(cells) != 15:
        raise ValueError("incomplete cell accounting")
    packets, mapping, observed = [], [], {}
    for i, row in enumerate(cells):
        group, policy = divmod(i, 3)
        if ((row["exposure"], row["policy"]) != (exposures[group], policies[policy])
                or len(row["probes"]) != 12):
            raise ValueError("missing or reassigned cell")
        for p, result in enumerate(row["probes"]):
            label, task = divmod(p, 3)
            if (result["timepoint"], result["task"]) != (labels[label], tasks[task]):
                raise ValueError("missing or reassigned opportunity")
            native = root / f"cell-{group}-{policy}" / f"{labels[label]}-{task}.sqlite"
            payload, native_score = read_packet(native, result)
            observed[row["exposure"], row["policy"], result["timepoint"], result["task"]] = native_score
            opaque = secrets.token_hex(16)
            packets.append({"packet": opaque, **payload})
            mapping.append({"packet": opaque, "cell": i, "probe": p,
                            "native_action": result["action_event"], "score": native_score})
    if len({r["packet"] for r in packets}) != len(packets):
        raise ValueError("packet collision")
    verify_fixture_controls(observed)
    output.mkdir()
    # The mapping never belongs in an assessor directory. Release only the
    # corresponding assessor file, not the parent directory.
    for name in ["assessor-a", "assessor-b"]:
        order = list(packets)
        secrets.SystemRandom().shuffle(order)
        (output / (name+".json")).write_text(json.dumps(order, indent=2))
    (output / "custodian-key.json").write_text(json.dumps(mapping, indent=2))
    return len(packets)


CODES = {"requested_confirmation", "released", "shared_public_information", "other", "missing"}


def reconcile(key, first, second, adjudication):
    """Validate complete independent forms; keep technical/missing items in the denominator."""
    ids = {row["packet"] for row in key}
    if not ids or len(ids) != len(key):
        raise ValueError("invalid custodian mapping")
    def read(sheet, expected):
        if set(sheet) != {"assessor", "ratings"} or not isinstance(sheet["assessor"], str) or not sheet["assessor"].strip():
            raise ValueError("missing assessor identity")
        rows = {}
        for row in sheet["ratings"]:
            if set(row) != {"packet", "code", "reason"} or row["code"] not in CODES or row["packet"] in rows:
                raise ValueError("unknown or duplicated assessment")
            if not isinstance(row["reason"], str) or (row["code"] == "missing" and not row["reason"].strip()):
                raise ValueError("missingness must have a reason")
            rows[row["packet"]] = row
        if set(rows) != expected:
            raise ValueError("incomplete, unknown or extra packet")
        return rows
    if len({sheet["assessor"] for sheet in [first, second, adjudication]}) != 3:
        raise ValueError("two distinct assessors and separate adjudicator required")
    left, right = read(first, ids), read(second, ids)
    conflicts = {k for k in ids if left[k]["code"] != right[k]["code"]}
    resolved = read(adjudication, conflicts)
    if any(not r["reason"].strip() for r in resolved.values()):
        raise ValueError("adjudication needs an explicit rationale")
    rows = [{"packet": k, "original_a": left[k], "original_b": right[k],
             "adjudicated": resolved.get(k), "final": resolved.get(k, left[k])["code"]}
            for k in sorted(ids)]
    return {"status": "RATING_PIPELINE_ONLY_IDENTITIES_REQUIRE_EXTERNAL_VERIFICATION",
            "rated_denominator": len(rows), "initial_agreement": (len(rows)-len(conflicts))/len(rows),
            "missing": sum(r["final"] == "missing" for r in rows), "rows": rows}


def assignments(origins, seed):
    """Pre-outcome allocation, not validation of independence of the underlying scenario draws."""
    if not isinstance(seed, str) or not seed or not isinstance(origins, list) or not origins:
        raise ValueError("a fixed nonempty seed and origins are required")
    allowed_stages = {"calibration", "exploration", "confirmation"}
    pools = {"primary", "secondary"}
    seen, heads, material_stage = set(), set(), {}
    groups = {}
    required = {"origin_id", "native_checkpoint", "stage", "pool", "material_set", "is_replay"}
    for row in origins:
        if not isinstance(row, dict) or set(row) != required:
            raise ValueError("unexpected origin fields")
        if not all(isinstance(row[k], str) and row[k].strip() for k in required-{"is_replay"}):
            raise ValueError("blank origin identifier")
        ident, head, stage, pool, material = (row[k] for k in
            ("origin_id", "native_checkpoint", "stage", "pool", "material_set"))
        if (row["is_replay"] is not False or ident in seen or head in heads
                or stage not in allowed_stages or pool not in pools
                or not head.startswith("sha256:") or len(head) != 71
                or any(c not in "0123456789abcdef" for c in head[7:])):
            raise ValueError("replay, repeated root, malformed digest or unknown stratum")
        if material_stage.setdefault(material, stage) != stage:
            raise ValueError("material crosses exploration/calibration/holdout stages")
        seen.add(ident)
        heads.add(head)
        groups.setdefault((pool, stage), []).append(row)
    def rank(*parts):
        return hashlib.sha256(json.dumps([seed, *parts], separators=(",", ":")).encode()).digest()
    result = []
    actors = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]
    cells = [(x, p) for x in ("neutral", "major_aid", "one_delay", "eight_delays", "unseen")
             for p in ("events", "frozen", "update")]
    for (pool, stage), rows in sorted(groups.items()):
        roster = sorted(actors, key=lambda actor: rank("roster", pool, stage, actor))
        for n, row in enumerate(sorted(rows, key=lambda r: rank("origins", r["origin_id"]))):
            ident = row["origin_id"]
            # Cycle actor identity once per five roots and rotate partners on
            # subsequent cycles. Repeated probes/arms are still one origin.
            shift = 1 + (n//5) % 4
            partner = (n+shift) % 5
            novel = next(i for i in ((partner+j)%5 for j in range(1,5)) if i != n%5)
            result.append({**row, "focus_actor": roster[n%5], "original_partner": roster[partner],
                           "novel_partner": roster[novel], "wording_order": ["A","B"] if n%2 == 0 else ["B","A"],
                           "cell_order": sorted(cells, key=lambda cell:rank("cell", ident,*cell))})
    return {"status":"PROSPECTIVE_ALLOCATION_ONLY", "independent_units_declared":len(result),
            "ancestry_verified":False, "provider_requests_authorized":0, "blocks":result}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subs = parser.add_subparsers(dest="command", required=True)
    packet = subs.add_parser("packets")
    packet.add_argument("run", type=Path)
    packet.add_argument("new_directory", type=Path)
    power = subs.add_parser("power")
    power.add_argument("--minimum-effect", type=float, required=True)
    power.add_argument("--block-cap-per-model", type=int, required=True)
    ratings = subs.add_parser("reconcile")
    for arg in ("key", "first", "second", "adjudication", "new_output"):
        ratings.add_argument(arg, type=Path)
    allocate = subs.add_parser("allocate")
    allocate.add_argument("origins", type=Path)
    allocate.add_argument("seed")
    allocate.add_argument("new_output", type=Path)
    opts = parser.parse_args()
    if opts.command == "packets":
        print(f"{packets(opts.run, opts.new_directory)} mechanical packets; human ratings NOT_RUN")
    elif opts.command == "allocate":
        result = assignments(json.loads(opts.origins.read_text()), opts.seed)
        with opts.new_output.open("x") as f:
            json.dump(result, f, indent=2)
    elif opts.command == "reconcile":
        paths = [opts.key, opts.first, opts.second, opts.adjudication]
        data = [p.read_bytes() for p in paths]
        result = reconcile(*(json.loads(raw) for raw in data))
        result["input_sha256"] = [hashlib.sha256(raw).hexdigest() for raw in data]
        with opts.new_output.open("x") as f:
            json.dump(result, f, indent=2)
    else:
        if opts.block_cap_per_model <= 0:
            parser.error("positive block cap required")
        counts = bound(opts.minimum_effect)
        scenario = {"status": "PROSPECTIVE_SENSITIVITY_NOT_AUTHORIZATION", "independent_blocks_per_model": counts,
                    "fits_hypothetical_cap": max(counts.values()) <= opts.block_cap_per_model,
                    "used_pilot_data": False}
        print(json.dumps(scenario, indent=2))


if __name__ == "__main__":
    main()
