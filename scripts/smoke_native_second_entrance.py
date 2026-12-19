"""Linux: python3 scripts/smoke_native_second_entrance.py path/to/realworld_demo.

Revisit one witnessed place via different entrances in the shipped Icehouse
world. Use the normal player terminal; projection and replay only corroborate
what it showed. This is not a test of generated geography or autonomous actors.
"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile

from smoke_native_chart_cutoff import read_projection, replay, visit


ORIGIN = Path(__file__).resolve().parents[1] / "docs/examples/messenger.json"
GREETING = "Good morning."
RETURN = "I am back for my notebook."
MOVE_MS = 60_000


def spoken(state, words):
    return [u for u in state["utterances"].values()
            if u["speaker_ref"] == "player" and u["exact_text"] == words]


def greeting_receipts(state):
    return {key: row for key, row in state["knowledge_receipts"].items()
            if GREETING in json.loads(row["permitted_payload"])["claims"]}


def main():
    demo = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="realworld-second-entrance-") as directory:
        root = Path(directory)
        parent, steps, circuit = (root / name for name in ("life", "steps", "circuit"))
        subprocess.run([demo, "init", "--session", str(parent), "--reviewed-world", str(ORIGIN)],
                       check=True, stdout=subprocess.DEVNULL)
        _, first = visit(demo, parent, ["/resume", "go Sunroom", f"/say {GREETING}",
                                        f"/fork {steps}", f"/fork {circuit}"])
        assert "你到了 Sunroom。" in first and "The windows catch the sun." in first, first
        before = read_projection(parent)
        [greeting] = spoken(before, GREETING)
        assert greeting["channel"] == "speech" and set(greeting["listener_refs"]) == {"host", "guest"}, greeting
        heard = greeting_receipts(before)
        assert sorted(row["observer_id"] for row in heard.values()) == ["guest", "host"], heard
        assert len({row["source_event_ref"] for row in heard.values()}) == 1, heard
        labels = {"host": "Eli", "guest": "Lou"}
        audience = "、".join(labels[listener] for listener in greeting["listener_refs"])
        greeted = f"你对{audience}说：「{GREETING}」"
        assert greeted in first, first
        assert not spoken(before, RETURN)
        ask_eli = f"/whisper Eli | {RETURN}"

        branch_ids = {before["branch_id"]}
        for branch, waypoints in [(steps, ["Steps"]), (circuit, ["Icehouse", "Loft"])]:
            metadata = json.loads((branch / "world.json").read_text(encoding="utf-8"))
            origin = metadata["fork_origin"]
            assert origin["source_branch_id"] == before["branch_id"], origin
            assert int(origin["source_open_seq"]) == int(before["seq"]), origin
            assert origin["source_open_head_digest"] == before["head_digest"], origin
            start = read_projection(branch)
            assert start["branch_id"] == metadata["branch_id"] and start["branch_id"] not in branch_ids
            branch_ids.add(start["branch_id"])
            assert int(start["sim_time_ms"]) == int(before["sim_time_ms"])
            assert spoken(start, GREETING) == [greeting] and greeting_receipts(start) == heard
            assert start["utterances"] == before["utterances"]

            inherited, left = visit(demo, branch, ["/resume", *(f"go {place}" for place in waypoints)])
            assert "你在 Sunroom。" in inherited and greeted in inherited, inherited
            for place in waypoints:
                assert f"你到了 {place}。" in left, left
            prior = read_projection(branch)
            assert int(prior["sim_time_ms"]) - int(start["sim_time_ms"]) == len(waypoints) * MOVE_MS
            assert prior["utterances"] == start["utterances"]
            opening, refusal = visit(demo, branch, ["/resume", ask_eli])
            assert f"你在 {waypoints[-1]}。" in opening and "从这里可通往 Sunroom。" in opening, opening
            assert "无法确认唯一在场的听者" in refusal and read_projection(branch) == prior, refusal

            _, back = visit(demo, branch, ["/resume", "go Sunroom"])
            assert "你到了 Sunroom。" in back and "The windows catch the sun." in back, back
            arrived = read_projection(branch)
            assert int(arrived["sim_time_ms"]) - int(prior["sim_time_ms"]) == MOVE_MS
            assert arrived["utterances"] == start["utterances"]
            opening, addressed = visit(demo, branch, ["/resume", ask_eli])
            assert "你在 Sunroom。The windows catch the sun." in opening, opening
            assert f"你对Eli低声说：「{RETURN}」" in addressed, addressed
            state = read_projection(branch)
            [message] = spoken(state, RETURN)
            assert message["channel"] == "whisper" and message["listener_refs"] == ["host"], message
            assert state["utterances"] == {**start["utterances"], message["utterance_id"]: message}
            assert int(state["sim_time_ms"]) - int(start["sim_time_ms"]) == (len(waypoints) + 1) * MOVE_MS
            assert replay(demo, branch)["player_view"]["location_id"] == "study"
            assert read_projection(branch) == state

        assert read_projection(parent) == before
        assert replay(demo, parent)["player_view"]["location_id"] == "study"
        print("Two entrances returned to Sunroom; Eli was reachable only after arrival. "
              "MOVE-only elapsed time: 120 s direct, 180 s via the circuit. "
              "Parent unchanged; replay reported live_posts=0.")


if __name__ == "__main__":
    main()
